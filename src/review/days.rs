//! The days the clip list is grouped by. Each can be closed, and stays so until it is opened again.

use super::{App, Clip, jobs, window};
use crate::media;
use crate::theme::{self, ACCENT, INK2, INK3, text};
use eframe::egui::{Align2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

pub(super) const FILE: &str = "closed-days.json";
pub(super) type Closed = BTreeMap<String, bool>;

/// One line of the list, by place in the clips.
#[derive(Debug, PartialEq)]
pub(super) enum Row {
    /// The first clip of a day, and how many there are.
    Day(usize, usize),
    Clip(usize),
}

/// A file's time on this computer's clock, like "2026-12-24" and "21:00".
pub(super) fn local(time: u64) -> (String, String) {
    let time = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let _ = unsafe { FileTimeToSystemTime(&time, &mut utc).and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local)) };
    (format!("{:04}-{:02}-{:02}", local.wYear, local.wMonth, local.wDay), format!("{:02}:{:02}", local.wHour, local.wMinute))
}

/// Newest day first, and the latest clip first in each. A cut comes right before what it was cut from.
pub(super) fn sort(clips: &mut [Clip]) {
    clips.sort_by(|a, b| (&b.day, &b.time, b.modified).cmp(&(&a.day, &a.time, a.modified)));
}

pub(super) fn rows(clips: &[Clip], closed: &Closed) -> Vec<Row> {
    let mut rows = Vec::with_capacity(clips.len() + 16);
    let mut first = 0;
    for day in clips.chunk_by(|a, b| a.day == b.day) {
        rows.push(Row::Day(first, day.len()));
        if !closed.contains_key(&day[0].day) {
            rows.extend((first..first + day.len()).map(Row::Clip));
        }
        first += day.len();
    }
    rows
}

/// The next clip that can be seen, below or above this one.
pub(super) fn neighbour(clips: &[Clip], closed: &Closed, path: Option<&Path>, below: bool) -> Option<PathBuf> {
    let seen = |c: &&Clip| !closed.contains_key(&c.day);
    let next = match path.and_then(|p| clips.iter().position(|c| c.path == p)) {
        None => clips.iter().find(seen),
        Some(at) if below => clips[at + 1..].iter().find(seen),
        Some(at) => clips[..at].iter().rfind(seen),
    };
    next.map(|c| c.path.clone())
}

/// Width of the outline left of the clips, drawn like Excel's: a box on the day and a line along its clips.
pub(super) const OUTLINE: f32 = 20.0;
const MIDDLE: f32 = 11.0;

/// The row of a day. True if it was clicked.
pub(super) fn header(ui: &mut Ui, rect: Rect, clips: &[Clip], closed: bool, selected: usize, holds_open: bool) -> bool {
    let day = &clips[0].day;
    let label = media::day_text(day).unwrap_or_else(|| day.clone());
    let r = ui.interact(rect, ui.scope_id().with(("day", day)), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, !closed, format!("{label}, {}", jobs::count(clips.len()))));
    theme::highlight(ui, &r, false);
    let center = pos2(rect.left() + MIDDLE, rect.center().y);
    let sign = Rect::from_center_size(center, vec2(11.0, 11.0));
    let stroke = Stroke::new(1.0, if r.hovered() { ACCENT } else { INK3 });
    let p = ui.painter();
    p.rect_stroke(sign, 0.0, stroke, StrokeKind::Inside);
    p.hline(sign.x_range().shrink(3.0), center.y, stroke);
    if closed {
        p.vline(center.x, sign.y_range().shrink(3.0), stroke);
    } else {
        p.vline(center.x, sign.bottom()..=rect.bottom(), Stroke::new(1.0, INK3));
    }
    // A closed day still tells what is in it.
    let ink = if closed && holds_open { ACCENT } else { INK2 };
    theme::line(ui, pos2(rect.left() + OUTLINE + 4.0, center.y), &label, ink, 120.0);
    let (note, ink) = match selected {
        n if closed && n > 0 => (format!("{n} of {} selected", clips.len()), ACCENT),
        _ => (clips.len().to_string(), INK3),
    };
    ui.painter().text(rect.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, note, text(12.0), ink);
    theme::focus_ring(ui, &r);
    r.clicked()
}

/// The part of a day's line beside one clip, which ends at the last. Clicking it closes the day, for when its box is out of view.
pub(super) fn outline(ui: &Ui, rect: Rect, clip: &Clip, last: bool) -> Response {
    // Not reachable with Tab, because the box does the same.
    let r = ui.interact(rect.with_max_x(rect.left() + OUTLINE), ui.scope_id().with(("outline", &clip.path)), Sense::CLICK);
    let stroke = Stroke::new(1.0, if r.hovered() { ACCENT } else { INK3 });
    let center = pos2(rect.left() + MIDDLE, rect.center().y);
    ui.painter().vline(center.x, rect.top()..=if last { center.y } else { rect.bottom() }, stroke);
    if last {
        ui.painter().hline(center.x..=center.x + 5.0, center.y, stroke);
    }
    r
}

impl App {
    pub(super) fn toggle_day(&mut self, day: String) {
        if self.closed.remove(&day).is_none() {
            self.closed.insert(day, true);
        }
        self.closed.retain(|day, _| self.clips.iter().any(|c| c.day == *day));
        if let Err(e) = window::save_states(FILE, &self.closed) {
            self.message = format!("Could not remember the closed days: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags::Name;
    use std::time::{Duration, SystemTime};

    fn clips(all: &[(&str, &str, u64)]) -> Vec<Clip> {
        let clip = |&(name, when, age): &(&str, &str, u64)| Clip {
            path: name.into(),
            name: Name::read(name),
            day: when[..10].into(),
            time: when[11..].into(),
            size: 0,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1000 - age),
        };
        let mut clips: Vec<_> = all.iter().map(clip).collect();
        sort(&mut clips);
        clips
    }

    #[test]
    fn closed_days_hide_their_clips() {
        let clips = clips(&[("b", "2026-12-24 21:00", 5), ("a", "2026-12-25 09:00", 3), ("c", "2026-12-24 22:00", 4), ("d", "2025-01-01 23:00", 9)]);
        let order: Vec<_> = clips.iter().map(|c| c.path.to_str().unwrap()).collect();
        assert_eq!(order, ["a", "c", "b", "d"]);
        use Row::*;
        assert_eq!(rows(&clips, &Closed::new()), [Day(0, 1), Clip(0), Day(1, 2), Clip(1), Clip(2), Day(3, 1), Clip(3)]);
        let closed = Closed::from([("2026-12-24".into(), true)]);
        assert_eq!(rows(&clips, &closed), [Day(0, 1), Clip(0), Day(1, 2), Day(3, 1), Clip(3)]);
        assert!(rows(&[], &closed).is_empty());

        let next = |from: Option<&str>, below| neighbour(&clips, &closed, from.map(Path::new), below).map(|p| p.to_str().unwrap().to_owned());
        assert_eq!(next(Some("a"), true).as_deref(), Some("d"));
        assert_eq!(next(Some("d"), false).as_deref(), Some("a"));
        assert_eq!(next(Some("b"), true).as_deref(), Some("d"));
        assert_eq!((next(Some("d"), true), next(Some("a"), false)), (None, None));
        assert_eq!(next(None, true).as_deref(), Some("a"));
    }

    #[test]
    fn cuts_stay_with_their_clip() {
        let clips = clips(&[("late", "2026-12-24 22:00", 8), ("early", "2026-12-24 21:00", 9), ("early cut", "2026-12-24 21:00", 1)]);
        assert_eq!(clips.iter().map(|c| c.path.to_str().unwrap()).collect::<Vec<_>>(), ["late", "early cut", "early"]);
    }

    #[test]
    fn file_times_become_days() {
        // Noon UTC is the same day in nearly every time zone.
        assert_eq!(local(134_430_192_000_000_000).0, "2026-12-29");
    }
}
