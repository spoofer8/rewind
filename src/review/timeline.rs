//! The timeline: a ruler that moves the playhead, and the audio tracks below it, where dragging selects a part of the clip.

use super::{App, time_text};
use crate::media::{self, POINTS};
use crate::theme::{self, ACCENT, INK, INK2, INK3, text};
use eframe::egui::{self, Align, Align2, Color32, CursorIcon, Layout, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use std::sync::Arc;
use std::thread;

/// Width of the track names and volumes beside the timeline.
const SIDE: f32 = 222.0;
/// Space between audio tracks.
pub(super) const GAP: f32 = 4.0;
pub(super) const RULER: f32 = 16.0;

/// What the pointer is moving. Times are in seconds.
#[derive(Clone, Copy)]
pub(super) enum Grab {
    Playhead,
    /// Pressed but not moved yet. Moving selects from `fixed` to the pointer.
    Press { at: f64, fixed: f64 },
    Select { fixed: f64 },
}

pub(super) struct Drag {
    grab: Grab,
    pub(super) at: f64,
    /// Whether the player has been sent exactly there, not just near it.
    exact: bool,
    was_playing: bool,
}

impl App {
    /// Selects from here to the end of the selection, or of the clip if the selection ends before this.
    pub(super) fn start_here(&mut self) {
        let (now, end) = (self.position(), self.open.as_ref().map_or(0.0, |o| o.end));
        self.set_trim(now, if end > now { end } else { f64::MAX });
    }

    pub(super) fn end_here(&mut self) {
        let (now, start) = (self.position(), self.open.as_ref().map_or(0.0, |o| o.start));
        self.set_trim(if start < now { start } else { 0.0 }, now);
    }

    /// The ruler, and one lane for each track with its switch and volume.
    pub(super) fn timeline(&mut self, ui: &mut Ui, area: Rect, lane: f32) {
        let Some(o) = self.open.as_mut().filter(|o| o.ready) else { return };
        let area = area.with_min_y(area.top() + RULER);
        let lane_at = |i: usize| Rect::from_min_size(area.min + vec2(0.0, i as f32 * (lane + GAP)), vec2(area.width(), lane));
        let plot_left = area.left() + SIDE;
        let waves = o.waves.lock().unwrap();
        let (mut changed, mut mute_changed, mut shown) = (false, false, 0);
        for (index, t) in o.tracks.iter_mut().enumerate().filter(|(_, t)| !t.hidden) {
            let rect = lane_at(shown);
            let color = theme::track_color(&t.name, shown);
            shown += 1;
            let side = Rect::from_min_max(rect.min, pos2(plot_left - 12.0, rect.bottom()));
            let mut ui = ui.new_child(UiBuilder::new().id_salt(index).max_rect(side).layout(Layout::left_to_right(Align::Center)));
            let ui = &mut ui;
            let r = theme::check(ui, &mut t.on, &t.name.to_lowercase(), &t.name, color, 102.0);
            if r.changed() {
                self.track_states.insert(t.name.clone(), t.on);
                mute_changed = true;
            }
            theme::slim_sliders(ui, 66.0, if t.on { color } else { INK3 });
            let slider = ui.add_enabled(t.on, egui::Slider::new(&mut t.gain, 0.0..=2.0).show_value(false)).labelled_by(r.id);
            // Changing the mix interrupts playback for a moment, so wait for the end of a drag.
            changed |= slider.drag_stopped() || (slider.changed() && !slider.dragged());
            ui.painter().text(side.right_center(), Align2::RIGHT_CENTER, format!("{:.0}%", t.gain * 100.0), text(12.0), if t.on { INK2 } else { INK3 });
            let wave = waves.get(index).map_or(&[][..], |w| w);
            plot(ui.painter(), rect.with_min_x(plot_left), if t.on { color } else { INK3 }, &[(wave, t.gain)], o.length);
        }
        drop(waves);
        if shown == 0 {
            plot(ui.painter(), lane_at(0).with_min_x(plot_left), INK3, &[], o.length);
            theme::line(ui, lane_at(0).left_center(), "no sound in this clip", INK2, SIDE);
            shown = 1;
        }
        if mute_changed && let Err(error) = super::window::save_states("track-states.json", &self.track_states) {
            self.message = format!("Could not save track mute settings: {error}");
        }
        if changed || mute_changed {
            self.mix();
        }
        self.scrub(ui, Rect::from_min_max(pos2(plot_left, area.top()), lane_at(shown - 1).max));
    }

    /// For fullscreen: everything that can be heard, in one lane.
    pub(super) fn slim_timeline(&mut self, ui: &mut Ui, area: Rect) {
        let Some(o) = self.open.as_ref().filter(|o| o.ready) else { return };
        let bar = area.with_min_y(area.top() + RULER);
        let waves = o.waves.lock().unwrap();
        let heard: Vec<_> = o.tracks.iter().zip(waves.iter()).filter(|(t, _)| t.on).map(|(t, w)| (w.as_slice(), t.gain)).collect();
        plot(ui.painter(), bar, INK2, &heard, o.length);
        drop(waves);
        self.scrub(ui, bar);
    }

    /// The ruler above `bar`, the playhead and the selection, and moving them with the mouse.
    fn scrub(&mut self, ui: &mut Ui, bar: Rect) {
        let Some((length, start, end)) = self.open.as_ref().map(|o| (o.length, o.start, o.end)) else { return };
        let r = ui.interact(bar.with_min_y(bar.top() - RULER).expand2(vec2(6.0, 0.0)), ui.scope_id().with("timeline"), Sense::click_and_drag());
        let now = self.position();
        r.widget_info(|| WidgetInfo::slider(true, now, "Position in seconds"));
        let per_second = bar.width() / length as f32;
        let x = |t: f64| bar.left() + t as f32 * per_second;
        let time = |x: f32| ((x - bar.left()) / per_second).clamp(0.0, length as f32) as f64;
        let selected = self.has_selection();
        let grab_at = |p: Pos2| {
            let (at, to_start, to_end) = (time(p.x), (p.x - x(start)).abs(), (p.x - x(end)).abs());
            match () {
                _ if p.y < bar.top() => Grab::Playhead,
                _ if !selected || to_start.min(to_end) > 7.0 => Grab::Press { at, fixed: at },
                _ if to_start < to_end => Grab::Press { at, fixed: end },
                _ => Grab::Press { at, fixed: start },
            }
        };
        if let Some(p) = r.hover_pos() {
            let (hint, cursor) = match grab_at(p) {
                Grab::Press { at, fixed } if at == fixed => ("drag to select, right-click to clear, drag the ruler to look around", CursorIcon::Crosshair),
                Grab::Playhead => ("drag to look around", CursorIcon::Default),
                _ => ("drag to move this end of the selection", CursorIcon::ResizeHorizontal),
            };
            self.hint = hint;
            ui.ctx().set_cursor_icon(cursor);
        }
        if r.secondary_clicked() {
            self.set_trim(0.0, f64::MAX);
        }

        let (pressed, latest, speed) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos(), i.pointer.velocity().x.abs() / per_second));
        if pressed
            && r.is_pointer_button_down_on()
            && let Some(p) = latest
        {
            let to = time(p.x);
            let mut drag = self.drag.take().unwrap_or_else(|| {
                let was_playing = !self.paused();
                self.pause(true);
                Drag { grab: grab_at(p), at: f64::NAN, exact: false, was_playing }
            });
            match drag.grab {
                Grab::Press { at, fixed } if ((to - at) as f32 * per_second).abs() > 3.0 => drag.grab = Grab::Select { fixed },
                _ => {}
            }
            if let (Grab::Select { fixed }, Some(o)) = (drag.grab, &mut self.open) {
                o.select(to.min(fixed), to.max(fixed));
            }
            // Fast movement shows the nearest keyframes, which is quicker; the exact picture follows when the pointer slows down.
            if to != drag.at || !drag.exact {
                drag.exact = to == drag.at || speed < 6.0;
                drag.at = to;
                self.seek(to, drag.exact);
            }
            self.drag = Some(drag);
        } else if let Some(drag) = self.drag.take() {
            // The pointer may have moved since the last frame that saw the button down.
            let to = latest.map_or(drag.at, |p| time(p.x));
            if let Grab::Select { fixed } = drag.grab {
                self.set_trim(to.min(fixed), to.max(fixed));
                self.seek(self.open.as_ref().map_or(to, |o| o.start), true);
            } else {
                self.seek(to, true);
            }
            self.pause(!drag.was_playing);
        }

        let now = self.position().min(length);
        let p = ui.painter();
        ruler(p, bar, length);
        if let Some((start, end)) = self.open.as_ref().filter(|_| self.has_selection()).map(|o| (x(o.start), x(o.end))) {
            let cut = Color32::from_black_alpha(150);
            p.rect_filled(bar.with_max_x(start), 0.0, cut);
            p.rect_filled(bar.with_min_x(end), 0.0, cut);
            // Drawn as square brackets around the part that is kept.
            for (at, inside) in [(start, 5.0), (end, -5.0)] {
                let line = Stroke::new(1.5, ACCENT);
                let (top, bottom) = (bar.top() - 1.0, bar.bottom() + 1.0);
                p.vline(at, top..=bottom, line);
                p.line_segment([pos2(at, top), pos2(at + inside, top)], line);
                p.line_segment([pos2(at, bottom), pos2(at + inside, bottom)], line);
            }
        }
        p.vline(x(now), bar.top() - 5.0..=bar.bottom(), Stroke::new(1.0, INK));
        p.rect_filled(Rect::from_center_size(pos2(x(now), bar.top() - 5.0), vec2(5.0, 3.0)), 0.0, INK);
    }
}

/// Times above the timeline, as close together as they can be read.
fn ruler(p: &egui::Painter, bar: Rect, length: f64) {
    const STEPS: [f64; 11] = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0];
    let per_second = bar.width() as f64 / length;
    let step = STEPS.into_iter().find(|s| s * per_second >= 56.0).unwrap_or(3600.0);
    p.hline(bar.x_range(), bar.top() - 1.0, theme::LINE);
    for i in 0..=(length / step) as usize {
        let t = i as f64 * step;
        let x = bar.left() + (t * per_second) as f32;
        p.vline(x, bar.top() - 5.0..=bar.top() - 1.0, theme::LINE);
        let label = time_text(t);
        // The last one gives way to the edge.
        if x + 30.0 < bar.right() {
            p.text(pos2(x + 3.0, bar.top() - 3.0), Align2::LEFT_BOTTOM, label.trim_end_matches(".00"), text(10.0), INK3);
        }
    }
}

/// Loudness over the clip as thin bars, the loudest of the given tracks and their volumes.
fn plot(p: &egui::Painter, rect: Rect, color: Color32, waves: &[(&[f32], f32)], length: f64) {
    const STEP: f32 = 3.0;
    p.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, color.gamma_multiply(0.35)));
    let columns = (rect.width() / STEP) as usize;
    let per_column = length * POINTS as f64 / columns as f64;
    for c in 0..columns {
        let from = (c as f64 * per_column) as usize;
        let to = (((c + 1) as f64 * per_column) as usize).max(from + 1);
        // Some of it may still be being read.
        let peak = |wave: &[f32]| wave.iter().take(to).skip(from).fold(0f32, |a, b| a.max(*b));
        let peak = waves.iter().map(|(wave, gain)| peak(wave) * gain).fold(0f32, f32::max);
        if peak > 0.0 {
            // Quiet speech should still be visible, so this is not linear.
            let height = peak.min(1.0).powf(0.6) * (rect.height() - 2.0);
            p.vline(rect.left() + (c as f32 + 0.5) * STEP, rect.bottom() - height..=rect.bottom(), Stroke::new(1.0, color));
        }
    }
}

/// Reads the loudness of every track in the background. Stops when the clip is closed.
pub(super) fn read_waves(ctx: &egui::Context, o: &super::Open) {
    let tracks = o.tracks.len();
    if tracks == 0 {
        return;
    }
    *o.waves.lock().unwrap() = vec![Vec::new(); tracks];
    let (waves, path, ctx) = (Arc::downgrade(&o.waves), o.path.clone(), ctx.clone());
    thread::spawn(move || {
        let done = media::waveforms(&super::beside("ffmpeg.exe"), &path, tracks, |peaks| {
            let Some(waves) = waves.upgrade() else { return false };
            let mut waves = waves.lock().unwrap();
            waves.iter_mut().zip(peaks).for_each(|(w, p)| w.push(*p));
            if waves[0].len() % (POINTS * 2) == 0 {
                ctx.request_repaint();
            }
            true
        });
        if let Err(e) = done {
            crate::background::log(&format!("No waveform: {e:#}"));
        }
        ctx.request_repaint();
    });
}
