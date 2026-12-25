//! Colours, the font and the few controls the clip window is made of. Everything is text and hairlines, like a terminal.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2,
    style::HandleShape, text::LayoutJob, vec2,
};
use std::{fs, path::PathBuf, sync::Arc};

const fn white(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

/// The window's tint. Windows blurs what is behind it.
pub fn ground(translucency: u32) -> Color32 {
    Color32::from_rgba_unmultiplied(8, 10, 10, (255 * (100 - translucency.min(100)) / 100) as u8)
}

const SOLID: Color32 = Color32::from_rgb(12, 15, 14);
pub const HOVER: Color32 = white(14);
const PICKED: Color32 = Color32::from_rgba_premultiplied(14, 26, 15, 26);
pub const LINE: Stroke = Stroke { width: 1.0, color: white(44) };
pub const INK: Color32 = Color32::from_rgb(218, 226, 220);
pub const INK2: Color32 = Color32::from_rgb(176, 188, 180);
pub const INK3: Color32 = Color32::from_rgb(144, 156, 148);
pub const ACCENT: Color32 = Color32::from_rgb(126, 231, 135);
pub const DANGER: Color32 = Color32::from_rgb(255, 106, 92);
pub const AMBER: Color32 = Color32::from_rgb(244, 190, 90);

pub fn track_color(name: &str, index: usize) -> Color32 {
    const COLORS: [Color32; 5] =
        [Color32::from_rgb(98, 206, 236), Color32::from_rgb(232, 134, 200), AMBER, Color32::from_rgb(160, 150, 255), Color32::from_rgb(200, 210, 204)];
    COLORS[["Game", "Voice chat", "Microphone", "Other"].iter().position(|n| *n == name).unwrap_or(index) % COLORS.len()]
}

pub fn text(size: f32) -> FontId {
    FontId::monospace(size)
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // JetBrains Mono if this user installed it, otherwise what comes with Windows.
    let own = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Microsoft\Windows\Fonts\JetBrainsMonoNerdFont-Medium.ttf");
    let files = [own, r"C:\Windows\Fonts\CascadiaMono.ttf".into(), r"C:\Windows\Fonts\consola.ttf".into()];
    if let Some(data) = files.iter().find_map(|f| fs::read(f).ok()) {
        fonts.font_data.insert("terminal".into(), Arc::new(egui::FontData::from_owned(data)));
        for family in [FontFamily::Monospace, FontFamily::Proportional] {
            fonts.families.get_mut(&family).unwrap().insert(0, "terminal".into());
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.animation_time = 0.0;
        s.spacing.item_spacing = vec2(6.0, 2.0);
        s.spacing.button_padding = vec2(6.0, 2.0);
        s.spacing.interact_size.y = 20.0;
        s.spacing.slider_rail_height = 2.0;
        for (_, font) in s.text_styles.iter_mut() {
            *font = text(12.0);
        }
        let v = &mut s.visuals;
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = SOLID;
        v.window_stroke = LINE;
        v.window_corner_radius = CornerRadius::ZERO;
        v.menu_corner_radius = CornerRadius::ZERO;
        v.popup_shadow = egui::Shadow::NONE;
        v.extreme_bg_color = Color32::from_black_alpha(70);
        v.handle_shape = HandleShape::Rect { aspect_ratio: 0.3 };
        v.slider_trailing_fill = true;
        v.selection.bg_fill = Color32::from_rgb(38, 84, 46);
        v.selection.stroke.color = ACCENT;
        let w = &mut v.widgets;
        for (state, fill) in
            [(&mut w.noninteractive, HOVER), (&mut w.inactive, HOVER), (&mut w.hovered, white(26)), (&mut w.active, HOVER), (&mut w.open, HOVER)]
        {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = LINE;
            state.fg_stroke.color = INK;
            state.corner_radius = CornerRadius::ZERO;
            state.expansion = 0.0;
        }
    });
}

/// Keyboard focus, drawn the same way everywhere.
pub fn focus_ring(ui: &Ui, r: &Response) {
    if r.has_focus() {
        ui.painter().rect_stroke(r.rect, 0.0, Stroke::new(1.0, INK), StrokeKind::Outside);
    }
}

/// A row under the pointer, or the picked one.
pub fn highlight(ui: &Ui, r: &Response, picked: bool) {
    if picked || r.hovered() {
        ui.painter().rect_filled(r.rect, 0.0, if picked { PICKED } else { HOVER });
    }
}

/// One line of text that ends in an ellipsis when there is no room. Returns where it ends.
pub fn line(ui: &Ui, at: egui::Pos2, value: &str, color: Color32, width: f32) -> f32 {
    let mut job = LayoutJob::simple_singleline(value.into(), text(12.0), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let end = at.x + galley.size().x;
    ui.painter().galley(at - vec2(0.0, galley.size().y / 2.0), galley, color);
    end
}

/// A name on its own colour, with ink that stays readable on any of them. Returns where it ends.
pub fn chip(ui: &Ui, at: egui::Pos2, value: &str, [r, g, b]: [u8; 3], width: f32) -> f32 {
    if width < 24.0 {
        return at.x;
    }
    let light = 299 * r as u32 + 587 * g as u32 + 114 * b as u32 > 128_000;
    let back = ui.painter().add(egui::Shape::Noop);
    let end = line(ui, at + vec2(4.0, 0.0), value, if light { Color32::BLACK } else { Color32::WHITE }, width - 8.0) + 4.0;
    let rect = Rect::from_min_max(at - vec2(0.0, 8.0), pos2(end, at.y + 8.0));
    ui.painter().set(back, egui::Shape::rect_filled(rect, 0.0, Color32::from_rgb(r, g, b)));
    end
}

/// A hairline box with its title, and a note on the right, set into the top edge.
pub fn pane(ui: &Ui, rect: Rect, title: &str, note: &str) {
    let note = ui.painter().text(rect.right_top() - vec2(14.0, 0.0), Align2::RIGHT_CENTER, note, text(12.0), INK2);
    pane_around(ui, rect, title, note.width());
}

/// The same box with a gap this wide in place of the note.
pub fn pane_around(ui: &Ui, rect: Rect, title: &str, gap: f32) {
    let p = ui.painter();
    let mut right = rect.right();
    if gap > 0.0 {
        p.hline(right - 8.0..=right, rect.top(), LINE);
        right -= 20.0 + gap;
    }
    let left = rect.left() + 14.0;
    let end = line(ui, pos2(left, rect.top()), title, ACCENT, right - left - 20.0);
    p.hline(rect.left()..=left - 6.0, rect.top(), LINE);
    p.hline(end + 6.0..=right, rect.top(), LINE);
    p.line_segment([rect.left_top(), rect.left_bottom()], LINE);
    p.line_segment([rect.right_top(), rect.right_bottom()], LINE);
    p.line_segment([rect.left_bottom(), rect.right_bottom()], LINE);
}

/// `[key label]`. `name` is what screen readers say.
pub fn button(ui: &mut Ui, key: &str, label: &str, name: &str, primary: bool) -> Response {
    let layout = |ui: &Ui, edge, hint, ink| {
        let mut job = LayoutJob::default();
        let gap = if key.is_empty() { "" } else { " " };
        for (part, color) in [("[", edge), (key, hint), (gap, hint), (label, ink), ("]", edge)] {
            job.append(part, 0.0, egui::TextFormat::simple(text(12.0), color));
        }
        ui.painter().layout_job(job)
    };
    let size = layout(ui, INK, INK, INK).size();
    let (rect, r) = ui.allocate_exact_size(vec2(size.x + 4.0, 20.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), name));
    let ink = if primary { ACCENT } else { INK };
    let galley = if r.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, 0.0, ACCENT);
        layout(ui, SOLID, SOLID, SOLID)
    } else {
        highlight(ui, &r, primary);
        layout(ui, if primary || r.hovered() { ACCENT } else { INK3 }, ACCENT, ink)
    };
    ui.painter().galley(rect.center() - size / 2.0, galley, ink);
    focus_ring(ui, &r);
    r
}

/// One of several words where one is always picked.
pub fn choice(ui: &mut Ui, role: Role, name: &str, picked: bool) -> bool {
    let galley = ui.painter().layout_no_wrap(name.into(), text(12.0), if picked { ACCENT } else { INK2 });
    let (rect, r) = ui.allocate_exact_size(vec2(galley.size().x + 14.0, 20.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(role, true, picked, name));
    highlight(ui, &r, picked);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, INK);
    if picked {
        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, ACCENT));
    }
    focus_ring(ui, &r);
    r.clicked()
}

/// `[x] label`. `name` is what screen readers say.
pub fn check(ui: &mut Ui, on: &mut bool, label: &str, name: &str, color: Color32, width: f32) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(Role::Switch, true, *on, name));
    highlight(ui, &r, false);
    let x = line(ui, rect.left_center(), if *on { "[x]" } else { "[ ]" }, if *on { color } else { INK3 }, width);
    line(ui, pos2(x + 7.0, rect.center().y), label, if *on { INK } else { INK3 }, rect.right() - x - 7.0);
    focus_ring(ui, &r);
    r
}

/// Makes the sliders in `ui` this wide and this colour, on a thin rail.
pub fn slim_sliders(ui: &mut Ui, width: f32, color: Color32) {
    ui.spacing_mut().slider_width = width;
    ui.spacing_mut().interact_size.y = 16.0;
    let ink = if ui.is_enabled() { INK } else { INK3 };
    let v = ui.visuals_mut();
    v.selection.bg_fill = color;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.noninteractive] {
        w.fg_stroke = Stroke::new(2.0, ink); // egui fills the knob with the rail's colour, so its outline is the knob
    }
    v.widgets.inactive.bg_fill = white(60);
}
