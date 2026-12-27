//! The clips page: the list, the player with its controls, and fullscreen.

use super::timeline::{GAP, RULER};
use super::{App, days, files, size_text, time_text};
use crate::media::{self, THUMB};
use crate::tags;
use crate::theme::{self, ACCENT, INK, INK2, INK3, button, text};
use eframe::egui::epaint::RectShape;
use eframe::egui::{self, Align, Align2, Color32, Id, Key, Layout, Rect, Role, Sense, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use eframe::glow::{self, HasContext};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

const ROW: f32 = 20.0;
pub(super) const ALL: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };
const MAX_ZOOM: f32 = 8.0;

/// The part of the picture to show after zooming in by `factor` around `at` and dragging it by `by`.
/// Everything is a share of the picture, and `at` and `by` are shares of the part shown now.
fn look(view: Rect, factor: f32, at: Vec2, by: Vec2) -> Rect {
    let size = (view.width() / factor).clamp(1.0 / MAX_ZOOM, 1.0);
    let min = view.min + at * (view.width() - size) - by * size;
    Rect::from_min_size(min.clamp(pos2(0.0, 0.0), pos2(1.0 - size, 1.0 - size)), Vec2::splat(size))
}

/// The name of a clip as a text field in its row. Returns the key that ended it, or Tab if it just lost the focus.
fn name_field(ui: &mut Ui, rect: Rect, id: Id, edit: &mut files::Rename) -> Option<Key> {
    let mut row = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(12.0, 0.0))));
    let field = egui::TextEdit::singleline(&mut edit.text).id(id).char_limit(120).desired_width(f32::INFINITY).margin(vec2(6.0, 2.0));
    let mut field = field.show(&mut row);
    let r = field.response.response;
    r.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "New name"));
    if std::mem::take(&mut edit.fresh) {
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(edit.text.chars().count()));
        field.state.cursor.set_char_range(Some(all));
        field.state.store(ui.ctx(), id);
        r.request_focus();
        return None;
    }
    r.lost_focus().then(|| [Key::Enter, Key::Escape].into_iter().find(|k| ui.input(|i| i.key_pressed(*k))).unwrap_or(Key::Tab))
}

impl App {
    pub(super) fn list(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let edge = Rect::from_min_max(area.right_top() + vec2(-252.0, -10.0), area.right_top() + vec2(-14.0, 10.0));
        let mut bar = ui.new_child(UiBuilder::new().max_rect(edge).layout(Layout::right_to_left(Align::Center)));
        self.selection_bar(&mut bar);
        theme::pane_around(ui, area, "clips", bar.min_rect().width());
        let mut ui = ui.new_child(UiBuilder::new().max_rect(area.shrink2(vec2(1.0, 10.0))));
        ui.spacing_mut().item_spacing.y = 0.0;
        let (mut picked, mut act, mut named, mut toggled) = (None, None, None, None);
        let list = days::rows(&self.clips, &self.closed);
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(&mut ui, ROW, list.len(), |ui, rows| {
            for row in &list[rows] {
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                let c = match *row {
                    days::Row::Clip(at) => {
                        let c = &self.clips[at];
                        let line = days::outline(ui, rect, c, self.clips.get(at + 1).is_none_or(|next| next.day != c.day));
                        if line.hovered() {
                            self.hint = "click the line to close this day";
                        }
                        if line.clicked() {
                            toggled = Some(c.day.clone());
                        }
                        c
                    }
                    days::Row::Day(first, count) => {
                        let clips = &self.clips[first..first + count];
                        let day = &clips[0].day;
                        let selected = clips.iter().filter(|c| self.marked.contains(&c.path)).count();
                        let holds_open = self.open.as_ref().is_some_and(|o| clips.iter().any(|c| c.path == o.path));
                        if days::header(ui, rect, clips, self.closed.contains_key(day), selected, holds_open) {
                            toggled = Some(day.clone());
                        }
                        continue;
                    }
                };
                let rect = rect.with_min_x(rect.left() + days::OUTLINE);
                // By file, so an open menu stays with its clip when a new one moves the rows.
                let id = ui.scope_id().with(&c.path);
                if let Some(edit) = self.renaming.as_mut().filter(|e| e.path == c.path) {
                    named = name_field(ui, rect, id.with("name"), edit);
                    continue;
                }
                let r = ui.interact(rect, id, Sense::click());
                let open = self.open.as_ref().is_some_and(|o| o.path == c.path);
                let marked = self.marked.contains(&c.path);
                let selected = marked || (open && self.marked.is_empty());
                r.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, c.name.heading()));
                let menu = r.context_menu_opened();
                theme::highlight(ui, &r, selected || menu);
                let at = |x: f32| pos2(rect.left() + x, rect.center().y);
                if marked {
                    ui.painter().rect_filled(rect.with_max_x(rect.left() + 2.0), 0.0, ACCENT);
                }
                if open {
                    theme::line(ui, at(6.0), ">", ACCENT, 10.0);
                }
                let size = ui.painter().text(rect.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, size_text(c.size), text(12.0), INK3);
                let room = size.left() - rect.left() - 26.0;
                let ink = if open { ACCENT } else { INK };
                let mut kind = &*c.name.kind;
                // A long name leaves room for the label.
                let title = if c.name.badge.is_some() { room - 80.0 } else { room };
                let mut end = theme::line(ui, at(18.0), &c.name.title, ink, title) - rect.left() + 10.0;
                if let Some(tag) = &c.name.badge {
                    end = theme::chip(ui, at(end), &tag.label, tag.color, room + 18.0 - end) - rect.left() + 6.0;
                    kind = kind.strip_prefix("Replay").unwrap_or(kind).trim();
                }
                if !kind.is_empty() && room + 18.0 - end > 24.0 {
                    theme::line(ui, at(end), &kind.to_lowercase(), INK2, room + 18.0 - end);
                }
                theme::focus_ring(ui, &r);
                if r.clicked() {
                    picked = Some((c.path.clone(), ui.input(|i| i.modifiers)));
                }
                if r.hovered() {
                    self.hint = "ctrl or shift click selects several clips to share";
                }
                if let Some(chosen) = files::menu(&r, c.name.badge.as_ref(), &self.config.tags, if marked { self.marked.len() } else { 0 }) {
                    act = Some((c.path.clone(), chosen));
                }
                if menu {
                    continue;
                }
                // Beside the list, so it does not cover the next names.
                let mut preview = egui::Tooltip::for_enabled(&r);
                preview.popup = preview.popup.align(egui::RectAlign::RIGHT_START);
                preview.show(|ui| match self.thumbs.get(&c.path) {
                    Some(id) => drop(ui.image((id, vec2(THUMB[0] as f32, THUMB[1] as f32)))),
                    None => drop(ui.label("no preview yet")),
                });
            }
        });
        match named {
            Some(Key::Escape) => self.renaming = None,
            Some(key) => self.finish_rename(key == Key::Enter),
            None => {}
        }
        if let Some(day) = toggled {
            self.toggle_day(day);
        }
        if let Some((path, act)) = act {
            self.act(ui.ctx(), path, act);
        }
        if let Some((path, keys)) = picked {
            self.pick(path, keys);
        }
    }

    pub(super) fn viewer(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let area = ui.available_rect_before_wrap();
        if self.player.is_none() {
            theme::pane(ui, area, "playback unavailable", "");
            let mut ui = ui.new_child(UiBuilder::new().max_rect(area.shrink(18.0)));
            ui.label("Install the Windows x64 libmpv-2.dll beside rewind.exe, then reopen Rewind.");
            ui.hyperlink_to("libmpv download instructions", "https://mpv.io/installation/");
            ui.label("Recording and Settings still work.");
            return;
        }
        let Some(o) = &self.open else {
            theme::pane(ui, area, "no clips yet", "");
            let note = format!("press {} to save the last {} seconds", self.config.save_key, self.config.seconds);
            ui.painter().text(area.center(), Align2::CENTER_CENTER, note, text(12.0), INK2);
            return;
        };
        theme::pane(ui, area, &o.title, &o.facts);
        if let (_, Some(tag)) = tags::split(&o.path.file_stem().unwrap_or_default().to_string_lossy()) {
            // Exactly over the label that starts the title.
            theme::chip(ui, area.left_top() + vec2(10.0, 0.0), &tag.label, tag.color, area.width() / 2.0);
        }
        let inner = Rect::from_min_max(area.min + vec2(10.0, 12.0), area.max - vec2(10.0, 6.0));

        let lanes = o.tracks.iter().filter(|t| !t.hidden).count().max(1) as f32;
        let lane = (inner.height() * 0.25 / lanes).clamp(20.0, 34.0);
        let lanes_top = inner.bottom() - RULER - lanes * (lane + GAP);
        let controls = Rect::from_min_max(pos2(inner.left(), lanes_top - 28.0), pos2(inner.right(), lanes_top - 6.0));
        self.video(ui, frame, inner.with_max_y(controls.top() - 6.0));
        self.controls(&mut ui.new_child(UiBuilder::new().max_rect(controls).layout(Layout::left_to_right(Align::Center))));
        self.timeline(ui, inner.with_min_y(lanes_top), lane);
    }

    fn video(&mut self, ui: &mut Ui, frame: &mut eframe::Frame, space: Rect) {
        let (Some(p), Some(o)) = (&self.player, &mut self.open) else { return };
        // The picture's own shape, so there are no black bars.
        let width = space.width().min(space.height() * o.aspect);
        let rect = Rect::from_center_size(space.center(), vec2(width, width / o.aspect));
        let mut r = ui.interact(rect, ui.scope_id().with("video"), if o.view == ALL { Sense::click() } else { Sense::click_and_drag() });
        r.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Play or pause"));
        let (mut factor, mut at) = (1.0, Vec2::ZERO);
        if let Some(pointer) = r.hover_pos() {
            factor = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta().y / 150.0).exp());
            at = (pointer - rect.min) / rect.size();
            self.hint = if o.view == ALL { "scroll to zoom in" } else { "drag to move the picture, right-click to see all of it" };
        }
        o.view = if r.secondary_clicked() { ALL } else { look(o.view, factor, at, r.drag_delta() / rect.size()) };
        if o.view != ALL {
            r = r.on_hover_and_drag_cursor(egui::CursorIcon::Move);
        }
        // Zoomed in, the picture is drawn larger to show more detail, up to all the pixels the clip has.
        let screen = ui.ctx().pixels_per_point();
        let scale = (screen / o.view.width()).min(o.width / rect.width()).max(screen);
        let (w, h) = ((rect.width() * scale) as i32, (rect.height() * scale) as i32);
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let gl = &self.gl;
            let resized = self.drawn != (w, h);
            if resized {
                self.drawn = (w, h);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            // The window repaints more often than the picture changes, for example under a moving pointer.
            if p.has_frame() || resized {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.texture), 0);
                p.draw(self.framebuffer.0.get(), w, h);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            }
        }
        let id = *self.texture_id.get_or_insert_with(|| frame.register_native_glow_texture(self.texture));
        ui.painter().add(RectShape::filled(rect, 0.0, Color32::WHITE).with_texture(id, o.view));
        if r.clicked() {
            self.toggle_play();
        }
        if r.double_clicked() {
            self.set_full(ui.ctx(), !self.full);
        }
    }

    /// The picture on the whole screen. The strip below it goes away when the pointer rests.
    pub(super) fn full_view(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        const REST: f32 = 2.0;
        let screen = ui.max_rect();
        ui.painter().rect_filled(screen, 0.0, Color32::BLACK);
        self.video(ui, frame, screen);
        let still = ui.input(|i| i.pointer.time_since_last_movement());
        if still >= REST && self.drag.is_none() && !egui::Popup::is_any_open(ui.ctx()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            return;
        }
        if still < REST {
            ui.ctx().request_repaint_after(Duration::from_secs_f32(REST - still + 0.05));
        }

        let strip = screen.with_min_y(screen.bottom() - 58.0);
        ui.painter().rect_filled(strip, 0.0, Color32::from_black_alpha(190));
        let row = strip.shrink2(vec2(14.0, 6.0));
        let mut left = ui.new_child(UiBuilder::new().max_rect(row.with_max_x(row.left() + 230.0)).layout(Layout::left_to_right(Align::Center)));
        self.play_button(&mut left);
        self.speed_menu(&mut left);
        left.label(egui::RichText::new(time_text(self.position())).font(text(14.0)).color(INK));
        let mut right = ui.new_child(UiBuilder::new().max_rect(row.with_min_x(row.right() - 60.0)).layout(Layout::right_to_left(Align::Center)));
        if button(&mut right, "", "exit", "Leave fullscreen", false).clicked() {
            self.set_full(ui.ctx(), false);
        }
        self.slim_timeline(ui, Rect::from_min_max(row.min + vec2(242.0, 0.0), row.max - vec2(72.0, 2.0)));
    }

    fn speed_menu(&mut self, ui: &mut Ui) {
        let Some(player) = &self.player else { return };
        let current = player.number("speed").unwrap_or(1.0);
        let mut selected = current;
        egui::ComboBox::from_id_salt("playback-speed")
            .width(72.0)
            .selected_text(format!("{current}×"))
            .show_ui(ui, |ui| {
                for rate in [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0] {
                    ui.selectable_value(&mut selected, rate, format!("{rate}×"));
                }
            }).response.on_hover_text("playback speed");
        if selected != current && let Err(e) = player.set("speed", &selected.to_string()) {
            self.message = format!("Could not change playback speed: {e:#}");
        }
    }

    fn play_button(&mut self, ui: &mut Ui) {
        let (label, name) = if self.paused() { ("play", "Play") } else { ("stop", "Pause") }; // same width, so nothing moves
        if button(ui, "", label, name, false).on_hover_text("space").clicked() {
            self.toggle_play();
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        let Some((selected, frame)) = self.open.as_ref().filter(|o| o.ready).map(|o| (o.end - o.start, o.frame)) else { return };
        if ui.available_width() < 720.0 {
            ui.spacing_mut().item_spacing.x = 2.0;
        }
        if button(ui, "", "<", "Previous frame", false).on_hover_text("previous frame (,)").clicked() {
            self.jump(-frame);
        }
        self.play_button(ui);
        if button(ui, "", ">", "Next frame", false).on_hover_text("next frame (.)").clicked() {
            self.jump(frame);
        }
        self.speed_menu(ui);
        ui.label(egui::RichText::new(time_text(self.position())).font(text(14.0)).color(INK));
        if button(ui, "i", "start", "Start here", false).on_hover_text("cut everything before this moment").clicked() {
            self.start_here();
        }
        if button(ui, "o", "end", "End here", false).on_hover_text("cut everything after this moment").clicked() {
            self.end_here();
        }
        if self.has_selection() && button(ui, "", "reset", "Clear the selection", false).clicked() {
            self.set_trim(0.0, f64::MAX);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if button(ui, "f", "full", "Fullscreen", false).on_hover_text("or double-click the picture").clicked() {
                self.set_full(ui.ctx(), true);
            }
            self.export_controls(ui, selected);
        });
    }

    fn export_controls(&mut self, ui: &mut Ui, length: f64) {
        if self.job.as_ref().is_some_and(|j| !j.listed) {
            return self.progress(ui);
        }
        ui.add_enabled_ui(self.job.is_none(), |ui| self.export_buttons(ui, length));
    }

    fn export_buttons(&mut self, ui: &mut Ui, length: f64) {
        let length = time_text(length);
        if button(ui, "", &format!("export {length}"), &format!("Export {length}"), true).on_hover_text("save the selection next to the original").clicked() {
            self.export(ui.ctx());
        }
        if !self.config.fireshare.trim().is_empty()
            && button(ui, "", "share", "Share", false).on_hover_text("upload to Fireshare and copy the link").clicked()
        {
            let open = self.open.iter().map(|o| o.path.clone()).collect();
            self.share(ui.ctx(), open, false);
        }
    }

}

/// `None` is asked for but not ready, or has no picture.
type Made = HashMap<PathBuf, Option<egui::TextureHandle>>;

/// Thumbnails, made one at a time as rows come into view.
pub(super) struct Thumbs {
    made: Arc<Mutex<Made>>,
    asked: mpsc::Sender<PathBuf>,
}

impl Thumbs {
    pub(super) fn new(ctx: &egui::Context) -> Self {
        let made = Arc::new(Mutex::new(Made::new()));
        let (asked, wanted) = mpsc::channel::<PathBuf>();
        let (shared, ctx) = (made.clone(), ctx.clone());
        thread::spawn(move || {
            let mut queue = Vec::new();
            while let Some(path) = queue.pop().or_else(|| wanted.recv().ok()) {
                queue.push(path);
                let new: Vec<_> = wanted.try_iter().collect();
                queue.extend(new.into_iter().rev());
                let path = queue.pop().unwrap(); // what came into view last goes first, from the top
                if let Ok(pixels) = media::thumbnail(&super::beside("ffmpeg.exe"), &path) {
                    let image = egui::ColorImage::from_rgba_unmultiplied(THUMB, &pixels);
                    let texture = ctx.load_texture("thumbnail", image, Default::default());
                    shared.lock().unwrap().insert(path, Some(texture));
                    ctx.request_repaint();
                }
            }
        });
        Self { made, asked }
    }

    /// Keeps the preview of a renamed clip.
    pub(super) fn moved(&self, from: &Path, to: &Path) {
        let mut made = self.made.lock().unwrap();
        if let Some(texture) = made.remove(from).flatten() {
            made.insert(to.to_owned(), Some(texture));
        }
    }

    fn get(&self, path: &Path) -> Option<egui::TextureId> {
        let mut made = self.made.lock().unwrap();
        if let Some(found) = made.get(path) {
            return found.as_ref().map(|t| t.id());
        }
        made.insert(path.to_owned(), None);
        let _ = self.asked.send(path.to_owned());
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooms_around_the_pointer_and_stays_inside_the_picture() {
        let at = vec2(0.25, 0.75);
        let shown = |view: Rect| view.min + at * view.size();
        let near = look(ALL, 2.0, at, Vec2::ZERO);
        assert_eq!(near.size(), Vec2::splat(0.5));
        assert!(shown(near).distance(shown(ALL)) < 1e-6);
        assert_eq!(look(near, 100.0, at, Vec2::ZERO).width(), 1.0 / MAX_ZOOM);
        // Zooming out anywhere ends at exactly the whole picture, which is how `video` knows it isn't zoomed.
        assert_eq!(look(near, 0.3, vec2(1.0, 0.0), Vec2::ZERO), ALL);
        // Dragging right shows what is further left, and stops at the edge.
        assert!(look(near, 1.0, at, vec2(0.1, 0.0)).left() < near.left());
        assert_eq!(look(near, 1.0, at, vec2(9.0, -9.0)).min, pos2(0.0, 0.5));
        assert_eq!(look(ALL, 1.0, at, vec2(0.5, 0.5)), ALL);
    }
}
