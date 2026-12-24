//! The settings page.

use super::App;
use crate::config::{MODIFIERS, hotkey_name};
use crate::tags::{LIMIT, Tag};
use crate::theme::{self, AMBER, INK, INK2, INK3, button};
use crate::{audio, background, share, video};
use anyhow::Result;
use eframe::egui::{self, Align, Id, Layout, RichText, Role, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::{thread, time::Duration};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetAsyncKeyState};
use windows::Win32::UI::Shell::*;
use windows::core::HSTRING;

const FIELD: f32 = 260.0;

fn section(ui: &mut Ui, title: &str, rows: impl FnOnce(&mut Ui)) {
    ui.add_space(8.0);
    let frame = egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 14, top: 10, bottom: 6 });
    let rect = frame.show(ui, rows).response.rect;
    theme::pane(ui, rect.shrink(1.0), title, "");
}

/// One setting: its name, a note, and its control on the right. The control gets the name's id as its label.
fn row(ui: &mut Ui, title: &str, note: &str, control: impl FnOnce(&mut Ui, Id)) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let y = rect.center().y;
    let end = theme::line(ui, rect.left_center(), &title.to_lowercase(), INK, 180.0);
    let right = rect.with_min_x(rect.right() - FIELD);
    theme::line(ui, pos2(rect.left() + 180.0, y), note, INK3, right.left() - rect.left() - 190.0);
    let label = ui.interact(rect.with_max_x(end), ui.scope_id().with(title), Sense::hover());
    label.widget_info(|| WidgetInfo::labeled(Role::Label, true, title));
    let mut side = ui.new_child(UiBuilder::new().id_salt(title).max_rect(right).layout(Layout::right_to_left(Align::Center)));
    control(&mut side, label.id);
}

fn amount(ui: &mut Ui, label: Id, value: &mut u32, range: std::ops::RangeInclusive<u32>, unit: &str, logarithmic: bool) {
    ui.add_sized([74.0, 20.0], egui::DragValue::new(value).range(range.clone()).suffix(unit)).labelled_by(label);
    theme::slim_sliders(ui, FIELD - 90.0, theme::ACCENT);
    ui.add(egui::Slider::new(value, range).show_value(false).logarithmic(logarithmic)).labelled_by(label);
}

fn field(ui: &mut Ui, label: Id, value: &mut String, width: f32) {
    ui.add(egui::TextEdit::singleline(value).desired_width(width).margin(vec2(6.0, 2.0))).labelled_by(label);
}

/// The end of a path that is too long to show.
fn short(path: &Path) -> String {
    let text = path.to_string_lossy();
    let extra = text.chars().count().saturating_sub(33);
    if extra == 0 { text.into() } else { format!("\u{2026}{}", text.chars().skip(extra + 1).collect::<String>()) }
}

/// Shows Explorer's file or folder dialog in front of the window, on its own thread so the window keeps drawing.
fn pick_path(ctx: &egui::Context, from: PathBuf, sound: bool) -> mpsc::Receiver<PathBuf> {
    let (picked, folder) = mpsc::channel();
    let (ctx, owner) = (ctx.clone(), unsafe { GetActiveWindow() }.0 as usize);
    thread::spawn(move || {
        let pick = || -> Result<PathBuf> {
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
                if sound {
                    use windows::{core::w, Win32::UI::Shell::Common::COMDLG_FILTERSPEC};
                    dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)?;
                    dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("WAV audio"), pszSpec: w!("*.wav") }])?;
                } else {
                    dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
                }
                if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(from.as_path()), None) {
                    dialog.SetFolder(&folder)?;
                }
                dialog.Show(Some(HWND(owner as *mut _)))?; // an error if it was cancelled
                let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let text = path.to_string();
                CoTaskMemFree(Some(path.0 as *const _));
                Ok(text?.into())
            }
        };
        if let Ok(path) = pick() {
            let _ = picked.send(path);
        }
        ctx.request_repaint();
    });
    folder
}

/// Waits for the keys of a new shortcut.
pub(super) struct KeyRecorder {
    /// Which of [`crate::config::Config::keys`].
    index: usize,
    /// False until the key that started this is up again.
    ready: bool,
    held: u32,
    refused: bool,
    released: f64,
}

/// The button that shows a shortcut and records a new one.
fn key_button(ui: &mut Ui, recorder: &mut Option<KeyRecorder>, index: usize, title: &str, key: &str) {
    let active = recorder.as_ref().filter(|r| r.index == index);
    let label = match active {
        Some(r) if r.held != 0 => MODIFIERS.iter().filter(|m| r.held & m.1 != 0).map(|m| format!("{}+", m.0)).collect(),
        Some(_) => "press the new keys".into(),
        None if key.is_empty() => "set keys".into(),
        None => key.to_owned(),
    };
    let now = if key.is_empty() { "not set" } else { key };
    if button(ui, "", &label, &format!("Change the keys for {title}, now {now}"), active.is_some()).clicked() {
        pressed_keys(); // forgets what was typed before
        *recorder = Some(KeyRecorder { index, ready: false, held: 0, refused: false, released: f64::MIN });
    }
}

/// What the row of a shortcut says beside it.
fn key_note(recorder: &Option<KeyRecorder>, index: usize, used_twice: bool) -> &'static str {
    match recorder.as_ref().filter(|r| r.index == index) {
        Some(r) if r.refused => "that key needs alt, ctrl or win with it",
        Some(_) => "esc cancels",
        None if used_twice => "used twice",
        None => "",
    }
}

/// Every key that is down, or was pressed since the last call, except modifiers.
fn pressed_keys() -> Vec<u32> {
    let is_key = |vk: &u32| !matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5);
    (8..255).filter(is_key).filter(|&vk| unsafe { GetAsyncKeyState(vk as i32) } != 0).collect()
}

impl App {
    /// Screens and sound devices come and go, so this runs whenever the settings are opened.
    pub(super) fn find_devices(&mut self) {
        self.monitors = video::monitors().unwrap_or_default().into_iter().map(|m| (m.id, m.name)).collect();
        self.devices = audio::devices().unwrap_or_default();
    }

    /// Reads the keyboard itself, because a combination that another program has taken never reaches the window.
    fn record_key(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.key_recorder else { return };
        let (time, focused, clicked) = ctx.input(|i| (i.time, i.focused, i.pointer.any_pressed()));
        if !focused || clicked {
            self.key_recorder = None;
            return;
        }
        if time - r.released >= 1.0 {
            r.released = time;
            background::send(background::RELEASE_KEYS);
        }
        ctx.request_repaint_after(Duration::from_millis(15));
        let down = |vk: i32| unsafe { GetAsyncKeyState(vk) } < 0;
        r.held = [(0x11, 2), (0x12, 1), (0x10, 4), (0x5B, 8), (0x5C, 8)].iter().filter(|k| down(k.0)).fold(0, |all, k| all | k.1);
        let pressed = pressed_keys();
        if !r.ready {
            r.ready = pressed.is_empty();
            return;
        }
        let Some(&code) = pressed.first() else { return };
        const ESCAPE: u32 = 0x1B;
        match hotkey_name(r.held, code) {
            _ if code == ESCAPE && r.held == 0 => self.key_recorder = None,
            Some(name) => {
                if let Some(key) = self.draft.key_mut(r.index) {
                    *key = name;
                }
                self.key_recorder = None;
            }
            None => r.refused = true,
        }
    }

    pub(super) fn settings(&mut self, ui: &mut Ui) {
        self.record_key(ui.ctx());
        if let Some(folder) = self.folder.as_ref().and_then(|f| f.try_recv().ok()) {
            self.draft.folder = folder;
        }
        if let Some(path) = self.sound_file.as_ref().and_then(|f| f.try_recv().ok()) {
            if crate::config::is_wave_path(&path) { self.draft.replay_sound = Some(path); }
            else { self.message = "Choose a WAV file".into(); }
        }
        let changed = self.draft != self.config || !self.token.trim().is_empty();
        let side = ((ui.available_width() - 860.0) / 2.0).max(0.0);
        let area = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
        let split = area.bottom() - if changed { 30.0 } else { 0.0 };
        let mut page = ui.new_child(UiBuilder::new().max_rect(area.with_max_y(split)));
        egui::ScrollArea::vertical().auto_shrink(false).show(&mut page, |ui| {
            ui.set_max_width(area.width() - 14.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            self.updates(ui, changed);
            self.rows(ui);
            ui.add_space(16.0);
        });
        if changed {
            let bar = area.with_min_y(split);
            let mut bar = ui.new_child(UiBuilder::new().max_rect(bar).layout(Layout::right_to_left(Align::Center)));
            self.save_bar(&mut bar);
        }
    }

    fn updates(&mut self, ui: &mut Ui, changed: bool) {
        section(ui, "updates", |ui| {
            #[cfg(target_arch = "x86_64")]
            {
                let state = background::send(background::UPDATE_STATUS).unwrap_or(0);
                let (note, action, command) = match state {
                    1 => ("checks automatically", "check for updates", background::UPDATE_CHECK),
                    2 => ("checking or downloading from GitHub…", "checking…", 0),
                    3 => ("you’re up to date", "check again", background::UPDATE_CHECK),
                    4 if changed => ("save or discard your settings first", "install and quit", 0),
                    4 if self.job.is_some() => ("wait for the export to finish", "install and quit", 0),
                    4 => ("save your replay before installing", "install and quit", background::UPDATE_QUIT),
                    5 => ("update failed; see rewind.log", "retry", background::UPDATE_CHECK),
                    6 => ("finish recording or saving first", "install and quit", 0),
                    _ => ("start or restart the tray app to check", "check for updates", 0),
                };
                row(ui, concat!("Rewind v", env!("CARGO_PKG_VERSION")), note, |ui, id| {
                    let clicked = ui.add_enabled_ui(command != 0, |ui| button(ui, "", action, action, command == background::UPDATE_QUIT).labelled_by(id).clicked()).inner;
                    if clicked {
                        let result = background::send(command);
                        if command == background::UPDATE_QUIT && result == Some(1) {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        } else {
                            ui.ctx().request_repaint();
                        }
                    }
                });
                if state == 2 { ui.ctx().request_repaint_after(Duration::from_secs(1)); }
            }
            #[cfg(not(target_arch = "x86_64"))]
            row(ui, concat!("Rewind v", env!("CARGO_PKG_VERSION")), "automatic updates are available on x64", |_, _| {});
        });
    }

    fn rows(&mut self, ui: &mut Ui) {
        let d = &mut self.draft;
        section(ui, "recording", |ui| {
            row(ui, "Clip folder", "where everything is saved", |ui, _| {
                let r = button(ui, "", &short(&d.folder), &format!("Change the clip folder, now {}", d.folder.display()), false);
                if r.on_hover_text(d.folder.to_string_lossy()).clicked() {
                    self.folder = Some(pick_path(ui.ctx(), d.folder.clone(), false));
                }
            });
            let sound = d.replay_sound.as_deref().map(short).unwrap_or_else(|| "hitmarker".into());
            row(ui, "Replay saved sound", &sound, |ui, _| {
                if button(ui, "", "choose WAV", "Choose replay sound", false).clicked() {
                    let from = d.replay_sound.as_deref().and_then(Path::parent).unwrap_or(&d.folder);
                    self.sound_file = Some(pick_path(ui.ctx(), from.into(), true));
                }
                if button(ui, "", "preview", "Preview replay sound", false).clicked()
                    && !background::play_alert(d.replay_sound.as_deref()) {
                    self.message = "Could not play this sound. Try a PCM WAV file.".into();
                }
                if d.replay_sound.is_some() && button(ui, "", "reset", "Use hitmarker", false).clicked() {
                    d.replay_sound = None;
                }
            });
            let follow = d.monitor == video::FOLLOW;
            let note = if follow { "captures the entire screen of the active app" } else { "the screen that is recorded" };
            row(ui, "Monitor", note, |ui, id| {
                let name = if follow { "follow focused app" } else {
                    self.monitors.iter().find(|m| m.0 == d.monitor).map_or("primary", |m| &m.1)
                };
                let list = egui::ComboBox::from_id_salt("monitor").width(FIELD - 12.0).selected_text(name).show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.monitor, String::new(), "primary");
                    ui.selectable_value(&mut d.monitor, video::FOLLOW.into(), "follow focused app");
                    for (id, name) in &self.monitors {
                        ui.selectable_value(&mut d.monitor, id.clone(), name);
                    }
                });
                list.response.labelled_by(id);
            });
            let memory = d.seconds as u64 * d.mbps as u64 / 8;
            row(ui, "Replay length", &format!("about {memory} MB at target bitrate"), |ui, id| {
                amount(ui, id, &mut d.seconds, 5..=1200, " s", true);
            });
            row(ui, "Quality", "higher is sharper, with larger files", |ui, id| {
                amount(ui, id, &mut d.mbps, 5..=200, " Mbps", false);
            });
            row(ui, "Frame rate", "frames per second", |ui, _| {
                    for fps in [120, 60, 30] {
                        if theme::choice(ui, Role::RadioButton, &fps.to_string(), d.fps == fps) {
                            d.fps = fps;
                        }
                    }
                });
        });
        section(ui, "shortcuts", |ui| {
            let keys = [("Save replay", &d.save_key), ("Start or stop recording", &d.record_key), ("Open this window", &d.open_key)];
            for (index, (title, key)) in keys.into_iter().enumerate() {
                let note = key_note(&self.key_recorder, index, d.used_twice(key));
                row(ui, title, note, |ui, _| key_button(ui, &mut self.key_recorder, index, title, key));
            }
        });
        section(ui, "tagged replays", |ui| {
            let mut removed = None;
            for i in 0..d.tags.len() {
                let index = 3 + i;
                let note = key_note(&self.key_recorder, index, d.used_twice(&d.tags[i].key));
                let tag = &mut d.tags[i];
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                let area = rect.with_max_x(rect.left() + 172.0);
                let mut side = ui.new_child(UiBuilder::new().id_salt(("tag", i)).max_rect(area).layout(Layout::left_to_right(Align::Center)));
                side.spacing_mut().interact_size = vec2(20.0, 16.0);
                side.color_edit_button_srgb(&mut tag.color).on_hover_text("colour");
                let name = egui::TextEdit::singleline(&mut tag.label).hint_text("name, like audio").char_limit(32);
                side.add(name.desired_width(124.0).margin(vec2(6.0, 2.0)));
                let area = rect.with_min_x(rect.right() - FIELD);
                theme::line(ui, pos2(rect.left() + 180.0, rect.center().y), note, INK3, area.left() - rect.left() - 190.0);
                let mut side = ui.new_child(UiBuilder::new().id_salt(("tag keys", i)).max_rect(area).layout(Layout::right_to_left(Align::Center)));
                if button(&mut side, "", "remove", &format!("Remove the tag {}", tag.label), false).clicked() {
                    removed = Some(i);
                }
                key_button(&mut side, &mut self.key_recorder, index, &tag.label, &tag.key);
            }
            if let Some(i) = removed {
                d.tags.remove(i);
                self.key_recorder = None;
            }
            row(ui, "New tag", "keys that save the replay with a name and colour", |ui, _| {
                if ui.add_enabled_ui(d.tags.len() < LIMIT, |ui| button(ui, "", "add", "Add a tag", false)).inner.clicked() {
                    d.tags.push(Tag::new(&d.tags));
                }
            });
        });
        section(ui, "sound", |ui| {
            let lanes = [
                ("Game", "fullscreen apps and game folders"),
                ("Voice chat", "Discord, TeamSpeak, Mumble"),
                ("Microphone", "Windows' default for calls"),
                ("Other", "every other app"),
            ];
            for ((title, automatic), choice) in lanes.into_iter().zip(&mut d.audio) {
                let device = self.devices.iter().find(|device| device.id == *choice);
                let (picked, note) = match (choice.as_str(), device) {
                    ("", _) => ("automatic", automatic),
                    (audio::OFF, _) => ("off", "this track stays silent"),
                    (_, Some(device)) if device.is_input => (&*device.name, "what this input hears"),
                    (_, Some(device)) => (&*device.name, "everything played on this output"),
                    (_, None) => ("not connected", "silent until the device is back"),
                };
                row(ui, title, note, |ui, id| {
                    let list = egui::ComboBox::from_id_salt(title).width(FIELD - 12.0).truncate().selected_text(picked);
                    let list = list.height(320.0).show_ui(ui, |ui| {
                        ui.selectable_value(choice, String::new(), "automatic");
                        ui.selectable_value(choice, audio::OFF.into(), "off");
                        for (is_input, heading) in [(false, "outputs"), (true, "inputs")] {
                            ui.label(RichText::new(heading).color(INK3));
                            for device in self.devices.iter().filter(|device| device.is_input == is_input) {
                                ui.selectable_value(choice, device.id.clone(), &device.name);
                            }
                        }
                    });
                    list.response.labelled_by(id);
                });
            }
        });
        section(ui, "sharing", |ui| {
            let note = if d.fireshare.trim().is_empty() { "optional; leave blank to disable sharing" } else if d.fireshare.trim().starts_with("https://") { "where share uploads clips" } else { "must start with https://" };
            row(ui, "Fireshare address", note, |ui, id| field(ui, id, &mut d.fireshare, FIELD - 12.0));
            row(ui, "Upload token", "encrypted by Windows for your account", |ui, id| {
                let hint = if self.has_token { "saved, type to replace it" } else { "not set" };
                let edit = egui::TextEdit::singleline(&mut self.token).password(true).hint_text(hint).desired_width(FIELD - 12.0).margin(vec2(6.0, 2.0));
                ui.add(edit).labelled_by(id);
            });
        });
        section(ui, "app", |ui| {
            row(ui, "Translucency", "how much shows through this window", |ui, id| amount(ui, id, &mut d.translucency, 0..=90, "%", false));
            row(ui, "Start with Windows", "waits in the tray", |ui, _| drop(theme::check(ui, &mut d.autostart, "", "Start with Windows", theme::ACCENT, 24.0)));
        });
    }

    fn save_bar(&mut self, ui: &mut Ui) {
        let d = &self.draft;
        let address = d.fireshare.trim();
        let sharing = address.starts_with("https://") || (address.is_empty() && self.token.trim().is_empty());
        let problem = if sharing { d.shortcut_problem() } else { Some("fix the Fireshare address above first") };
        let restarts = !d.same_capture(&self.config);
        let save = ui.add_enabled_ui(problem.is_none(), |ui| button(ui, "", "save", "Save changes", true)).inner.clicked();
        if button(ui, "", "discard", "Discard changes", false).clicked() {
            self.draft = self.config.clone();
            self.token.clear();
        }
        let (color, note) = match (problem, restarts) {
            (Some(problem), _) => (AMBER, problem),
            (_, true) => (INK2, "saving restarts the recorder and clears the current replay"),
            _ => (INK3, ""),
        };
        ui.label(RichText::new(note).color(color));
        if !save {
            return;
        }
        let token = std::mem::take(&mut self.token);
        let saved = self.draft.save().map_err(Into::into).and_then(|()| if token.trim().is_empty() { Ok(()) } else { share::token::save(&token) });
        match saved {
            Ok(()) => {
                self.config = self.draft.clone();
                self.has_token = share::token::load().is_ok();
                self.message = "Settings saved".into();
                background::send(background::RELOAD);
                self.scan();
            }
            Err(e) => self.message = format!("Could not save settings: {e:#}"),
        }
    }
}
