//! What the right-click menu of a clip does.

use super::{App, days};
use crate::tags::{self, Badge, Tag};
use crate::theme::{DANGER, INK3};
use anyhow::Result;
use eframe::egui::{self, Color32, Rect, Response, RichText, pos2, vec2};
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::{fs, thread, time::Duration};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_SHARING_VIOLATION, HWND};
use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, IDataObject};
use windows::Win32::System::Ole::{OleFlushClipboard, OleSetClipboard};
use windows::Win32::UI::Shell::*;
use windows::core::{HSTRING, PCWSTR};

pub(super) enum Act {
    Rename,
    Tag(Option<Badge>),
    Copy,
    Show,
    Delete,
    /// Shares every selected clip.
    Share,
    Deselect,
}

/// A clip's name while it is typed in the list.
pub(super) struct Rename {
    pub path: PathBuf,
    pub text: String,
    /// Not focused yet.
    pub fresh: bool,
}

/// The menu of one row, and what was picked in it. `selected` counts the clips if this is one of them.
pub(super) fn menu(row: &Response, badge: Option<&Badge>, tags: &[Tag], selected: usize) -> Option<Act> {
    let mut act = None;
    row.context_menu(|ui| {
        ui.set_min_width(150.0);
        // Only what works on all of them, so nothing here looks like it does more or less than it says.
        if selected > 1 {
            if ui.button(format!("share {}", super::jobs::count(selected))).on_hover_text("upload to Fireshare and copy the links").clicked() {
                act = Some(Act::Share);
            }
            if ui.button("clear selection").clicked() {
                act = Some(Act::Deselect);
            }
            return;
        }
        if ui.button("rename").clicked() {
            act = Some(Act::Rename);
        }
        if badge.is_some() || !tags.is_empty() {
            egui::containers::menu::SubMenuButton::new("tag").ui(ui, |ui| {
                ui.set_min_width(110.0);
                for tag in tags.iter().map(Tag::badge) {
                    // Room for the colour, which is painted because not every font has a square.
                    let r = ui.add(egui::Button::new(format!("   {}", tag.label)).selected(badge == Some(&tag)));
                    let [red, green, blue] = tag.color;
                    let square = Rect::from_center_size(pos2(r.rect.left() + 12.0, r.rect.center().y), vec2(10.0, 10.0));
                    ui.painter().rect_filled(square, 0.0, Color32::from_rgb(red, green, blue));
                    if r.clicked() {
                        act = Some(Act::Tag(Some(tag)));
                    }
                }
                if badge.is_some() && ui.button(RichText::new("   no tag").color(INK3)).clicked() {
                    act = Some(Act::Tag(None));
                }
            });
        }
        if ui.button("copy").on_hover_text("then paste it into a chat or a folder").clicked() {
            act = Some(Act::Copy);
        }
        if ui.button("show in explorer").clicked() {
            act = Some(Act::Show);
        }
        ui.separator();
        if ui.button(RichText::new("delete").color(DANGER)).on_hover_text("moves it to the Recycle Bin").clicked() {
            act = Some(Act::Delete);
        }
    });
    act
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

impl App {
    pub(super) fn act(&mut self, ctx: &egui::Context, path: PathBuf, act: Act) {
        let open = self.open.as_ref().is_some_and(|o| o.path == path);
        if matches!(act, Act::Rename | Act::Delete) && self.busy(&path) {
            return;
        }
        match act {
            Act::Rename => self.renaming = Some(Rename { text: tags::split(&stem(&path)).0, path, fresh: true }),
            Act::Tag(badge) => drop(self.rename(&path, &tags::join(&tags::split(&stem(&path)).0, badge.as_ref()))),
            Act::Copy => self.message = copy(&path).map_or_else(|e| format!("Could not copy the clip: {e}"), |()| "Clip copied, ready to paste".into()),
            Act::Show => self.in_shell(ctx, move || show(&path).map_or_else(|e| format!("Could not open Explorer: {e}"), |()| String::new())),
            Act::Share => self.share_marked(ctx),
            Act::Deselect => self.marked.clear(),
            Act::Delete => {
                if open {
                    // Lets go of the file, and moves to the next clip like a mail program does.
                    let near = |below| days::neighbour(&self.clips, &self.closed, Some(&path), below);
                    let any = || self.clips.iter().find(|c| c.path != path).map(|c| c.path.clone());
                    let next = near(true).or_else(|| near(false)).or_else(any);
                    match next {
                        Some(next) => self.load(next),
                        None => {
                            self.open = None;
                            let _ = self.player.as_ref().map(|p| p.command(&["stop"]));
                        }
                    }
                }
                let owner = self.hwnd.0 as usize;
                self.in_shell(ctx, move || recycle(&path, owner));
            }
        }
    }

    /// Ends typing a name. After Enter a name that does not work can be corrected.
    pub(super) fn finish_rename(&mut self, enter: bool) {
        let Some(edit) = self.renaming.take() else { return };
        let name = edit.text.trim();
        let done = match tags::name_problem(name) {
            Some(problem) => {
                self.message = problem.into();
                false
            }
            None => self.rename(&edit.path, &tags::join(name, tags::split(&stem(&edit.path)).1.as_ref())),
        };
        if enter && !done {
            self.renaming = Some(Rename { fresh: true, ..edit });
        }
    }

    /// False if the clip kept its old name.
    fn rename(&mut self, from: &Path, name: &str) -> bool {
        let to = from.with_file_name(format!("{name}.{}", from.extension().unwrap_or_default().to_string_lossy()));
        if to == from {
            return true;
        }
        if self.busy(from) {
            return false;
        }
        if let Err(problem) = move_file(from, &to) {
            self.message = problem;
            return false;
        }
        self.message.clear();
        let new = to.clone();
        self.thumbs.moved(from, &to);
        if self.marked.remove(from) {
            self.marked.insert(to.clone());
        }
        match &mut self.open {
            Some(o) if o.path == from && o.ready => {
                o.title = tags::Name::read(name).heading();
                o.path = to;
            }
            Some(o) if o.path == from => self.load(to),
            _ => {}
        }
        self.scan();
        // Without its date a clip can move to another day. It should not vanish into a closed one.
        if let Some(day) = self.clips.iter().find(|c| c.path == new).map(|c| c.day.clone()).filter(|d| self.closed.contains_key(d)) {
            self.toggle_day(day);
        }
        true
    }

    /// For calls that may wait for Windows or ask something. What they return is shown as the message.
    fn in_shell(&self, ctx: &egui::Context, call: impl FnOnce() -> String + Send + 'static) {
        let (said, ctx) = (self.said.0.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = said.send(call());
            ctx.request_repaint();
        });
    }
}

/// Unlike [`fs::rename`], never replaces another file.
fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    let moved = unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVE_FILE_FLAGS(0)) };
    moved.map_err(|e| match e.code() {
        c if c == ERROR_ALREADY_EXISTS.to_hresult() || c == ERROR_FILE_EXISTS.to_hresult() => "Another clip already has that name".into(),
        c if c == ERROR_SHARING_VIOLATION.to_hresult() => "The clip is still in use, try again in a moment".into(),
        _ => format!("Could not rename the clip: {}", e.message()),
    })
}

/// Puts the file itself on the clipboard, as Explorer does.
fn copy(path: &Path) -> windows::core::Result<()> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        OleSetClipboard(&data)?;
        OleFlushClipboard() // so it can still be pasted after the window is closed
    }
}

fn show(path: &Path) -> windows::core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let mut item = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None)?;
        let shown = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item as *const _));
        shown
    }
}

/// Moves a clip to the Recycle Bin. Windows asks first if it could only be deleted for good.
fn recycle(path: &Path, owner: usize) -> String {
    const DELETE: u32 = 0x1_0000;
    // The waveform or the preview may still be read.
    let free = || fs::File::options().access_mode(DELETE).share_mode(7).open(path).is_ok();
    if !(0..20).any(|_| free() || { thread::sleep(Duration::from_millis(100)); false }) {
        return "The clip is still in use, so it was not deleted".into();
    }
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut job = SHFILEOPSTRUCTW {
        hwnd: HWND(owner as *mut _),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    let failed = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        SHFileOperationW(&mut job)
    };
    match failed {
        0 if !job.fAnyOperationsAborted.as_bool() => "Moved to the Recycle Bin".into(),
        _ if path.exists() => "The clip was not deleted".into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_never_replaces_a_clip() {
        let dir = std::env::temp_dir().join(format!("rewind-rename-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let [a, b, upper] = ["a.mp4", "b.mp4", "A.mp4"].map(|n| dir.join(n));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert!(move_file(&a, &b).unwrap_err().contains("already"));
        assert_eq!((fs::read(&a).unwrap(), fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()));
        move_file(&a, &upper).unwrap();
        let reader = fs::File::options().read(true).share_mode(1).open(&b).unwrap();
        assert!(move_file(&b, &dir.join("c.mp4")).unwrap_err().contains("in use"));
        drop(reader);
        fs::remove_dir_all(&dir).unwrap();
    }
}
