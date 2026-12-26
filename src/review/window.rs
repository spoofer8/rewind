//! What Windows' title bar and borders normally do, plus the line at the bottom.

use super::{App, TITLE, size_text};
use crate::background::{IS_CAPTURING, IS_KEY_TAKEN, IS_RECORDING};
use crate::theme::{self, ACCENT, AMBER, DANGER, INK, INK2, INK3};
use eframe::egui::viewport::ResizeDirection as Edge;
use eframe::egui::{self, Color32, CursorIcon, PointerButton, Rect, Role, Sense, Stroke, StrokeKind, Ui, ViewportCommand as Do, WidgetInfo, pos2, vec2};
use windows::Win32::Graphics::Dwm::{DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON};

/// Width of the minimise, maximise and close buttons.
const BUTTON: f32 = 40.0;

pub(super) fn decorate(window: HWND) -> windows::core::Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let size = GetSystemMetrics(metric);
            // Resource 1 is the same multi-size icon as Explorer and the Start shortcut.
            let icon = LoadImageW(Some(module.into()), windows::core::PCWSTR(1usize as *const u16), IMAGE_ICON, size, size, LR_SHARED)?;
            SendMessageW(window, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
        }
    }
    Ok(())
}

pub(super) fn backdrop(window: HWND) -> windows::core::Result<()> {
    let (dark, blur) = (1u32, DWMSBT_TRANSIENTWINDOW);
    unsafe {
        DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4)?;
        // Extend from below so DWM does not draw its own caption buttons.
        DwmExtendFrameIntoClientArea(window, &MARGINS { cyBottomHeight: 20_000, ..Default::default() })?;
        DwmSetWindowAttribute(window, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const blur).cast(), 4)
    }
}

impl App {
    /// The pages on the left, the window's buttons on the right. The space between moves the window.
    pub(super) fn top_line(&mut self, ui: &mut Ui) {
        let unsaved = self.draft != self.config || !self.token.trim().is_empty();
        for (settings, name) in [(false, "clips"), (true, if unsaved { "settings*" } else { "settings" })] {
            if theme::choice(ui, Role::Tab, name, self.in_settings == settings) && self.in_settings != settings {
                self.in_settings = settings;
                self.key_recorder = None;
                if settings {
                    self.pause(true);
                    self.find_devices();
                }
            }
        }
        let space = ui.available_rect_before_wrap();
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let buttons = [("Close", Do::Close), (if maximized { "Restore" } else { "Maximise" }, Do::Maximized(!maximized)), ("Minimise", Do::Minimized(true))];
        let mut right = space.right();
        for (name, action) in buttons {
            let rect = Rect::from_min_max(pos2(right - BUTTON, space.top()), pos2(right, space.bottom()));
            right = rect.left();
            if window_button(ui, rect, name) {
                ui.ctx().send_viewport_cmd(action);
            }
        }
        let r = ui.interact(space.with_max_x(right), ui.scope_id().with("move"), Sense::click_and_drag());
        if r.double_clicked() {
            ui.ctx().send_viewport_cmd(Do::Maximized(!maximized));
        } else if r.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(Do::StartDrag);
        }
    }

    /// Lets the window be resized by its edges. Comes after everything else, so its pointer wins.
    pub(super) fn edges(&self, ctx: &egui::Context) {
        let (window, at, pressed, fixed) = ctx.input(|i| {
            let v = i.viewport();
            (i.content_rect(), i.pointer.hover_pos(), i.pointer.primary_pressed(), v.maximized == Some(true) || self.full)
        });
        let Some(at) = at.filter(|_| !fixed && self.drag.is_none()) else { return };
        let (left, right) = (at.x < window.left() + 5.0, at.x > window.right() - 5.0);
        // The buttons reach the top edge, where they are easiest to hit.
        let top = at.y < window.top() + 4.0 && at.x < window.right() - 3.0 * BUTTON;
        let bottom = at.y > window.bottom() - 5.0;
        let (edge, cursor) = match (left, right, top, bottom) {
            (true, _, true, _) => (Edge::NorthWest, CursorIcon::ResizeNwSe),
            (true, _, _, true) => (Edge::SouthWest, CursorIcon::ResizeNeSw),
            (_, true, _, true) => (Edge::SouthEast, CursorIcon::ResizeNwSe),
            (true, ..) => (Edge::West, CursorIcon::ResizeHorizontal),
            (_, true, ..) => (Edge::East, CursorIcon::ResizeHorizontal),
            (_, _, true, _) => (Edge::North, CursorIcon::ResizeVertical),
            (_, _, _, true) => (Edge::South, CursorIcon::ResizeVertical),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if pressed {
            ctx.send_viewport_cmd(Do::BeginResize(edge));
        }
    }

    /// The last message, what the pointer can do, or some facts; and what the recorder is doing on the right.
    pub(super) fn bottom_line(&mut self, ui: &Ui, rect: Rect) {
        ui.painter().hline(rect.x_range(), rect.top(), theme::LINE);
        let rect = rect.shrink2(vec2(10.0, 0.0));
        let (color, state) = match self.status {
            None => (INK3, "recorder is not running".to_owned()),
            Some(s) if s & IS_KEY_TAKEN != 0 => (AMBER, "another program uses one of your shortcuts".to_owned()),
            Some(s) if s & IS_RECORDING != 0 => (DANGER, "recording".to_owned()),
            Some(s) if s & IS_CAPTURING != 0 => (ACCENT, format!("keeping the last {}s", self.config.seconds)),
            Some(_) => (INK3, "starting capture".to_owned()),
        };
        let state = ui.painter().text(rect.right_center(), egui::Align2::RIGHT_CENTER, state, theme::text(12.0), INK2);
        ui.painter().circle_filled(state.left_center() - vec2(10.0, 0.0), 3.0, color);

        let hint = std::mem::take(&mut self.hint);
        let (color, note) = if !self.message.is_empty() {
            (INK, self.message.clone())
        } else if !hint.is_empty() {
            (INK2, hint.to_owned())
        } else {
            let total = size_text(self.clips.iter().map(|c| c.size).sum());
            let (save, record) = (&self.config.save_key, &self.config.record_key);
            (INK3, format!("{} clips  {total}   {save} save  {record} record", self.clips.len()))
        };
        theme::line(ui, rect.left_center(), &note, color, state.left() - rect.left() - 40.0);
    }
}

fn window_button(ui: &Ui, rect: Rect, name: &str) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(name), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let close = name == "Close";
    let ink = if r.hovered() { if close { Color32::BLACK } else { INK } } else { INK2 };
    if r.hovered() {
        ui.painter().rect_filled(rect, 0.0, if close { DANGER } else { theme::HOVER });
    }
    let (p, line) = (ui.painter(), Stroke::new(1.0, ink));
    let icon = Rect::from_center_size(rect.center(), vec2(9.0, 9.0));
    match name {
        "Close" => {
            p.line_segment([icon.left_top(), icon.right_bottom()], line);
            p.line_segment([icon.right_top(), icon.left_bottom()], line);
        }
        "Minimise" => drop(p.hline(icon.x_range(), icon.center().y, line)),
        "Maximise" => drop(p.rect_stroke(icon, 0.0, line, StrokeKind::Middle)),
        _ => {
            p.rect_stroke(Rect::from_min_max(icon.min + vec2(0.0, 2.0), icon.max - vec2(2.0, 0.0)), 0.0, line, StrokeKind::Middle);
            p.line_segment([icon.min + vec2(2.0, 0.0), icon.right_top()], line);
            p.line_segment([icon.right_top(), icon.max - vec2(0.0, 2.0)], line);
        }
    }
    theme::focus_ring(ui, &r);
    r.clicked()
}

/// Minimize rather than hide so the taskbar stays available to restore the viewer.
pub(crate) fn present(toggle: bool) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let Ok(window) = FindWindowW(None, TITLE) else { return false };
        if toggle && IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_MINIMIZE);
        } else {
            let _ = ShowWindowAsync(window, if IsIconic(window).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(window);
        }
        true
    }
}

pub(super) fn player(cc: &eframe::CreationContext<'_>) -> anyhow::Result<crate::player::Player> {
    use anyhow::Context;
    let loader = cc.get_proc_address.clone().context("OpenGL is not available")?;
    // Sharing decoded frames with OpenGL instead of copying them uses considerably more VRAM on NVIDIA.
    let options = [("vo", "libmpv"), ("hwdec", "d3d11va-copy"), ("gpu-hwdec-interop", "no"),
        ("pause", "yes"), ("keep-open", "yes"), ("osd-level", "0"), ("config", "no"), ("ytdl", "no")];
    let mut player = crate::player::Player::new(&super::beside("libmpv-2.dll"), &options)?;
    let ctx = cc.egui_ctx.clone();
    player.attach(&loader, Box::new(move || ctx.request_repaint()))?;
    Ok(player)
}

/// What the window remembers besides the settings.
pub(super) fn load_states(file: &str) -> std::collections::BTreeMap<String, bool> {
    std::fs::read(crate::config::dir().join(file)).ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub(super) fn save_states(file: &str, states: &std::collections::BTreeMap<String, bool>) -> anyhow::Result<()> {
    let dir = crate::config::dir();
    std::fs::create_dir_all(&dir)?;
    Ok(crate::config::replace(&dir.join(file), &serde_json::to_vec(states)?)?)
}
