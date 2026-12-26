//! Selecting clips in the list, and exporting and sharing them in the background, one job at a time.

use super::{App, beside};
use crate::export::{self, Edit};
use crate::theme::{ACCENT, INK3, button};
use crate::{background, share};
use eframe::egui::{self, Modifiers, Stroke, Ui};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::{env, thread};

enum Done {
    File(Result<PathBuf, String>),
    Links(share::Shared),
}

#[derive(Default)]
struct State {
    stage: String,
    progress: f32,
    done: Option<Done>,
}

pub(super) struct Job {
    state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    worker: thread::JoinHandle<()>,
    /// The clips it reads.
    pub files: Vec<PathBuf>,
    /// Started from the clips selected in the list, which then shows the progress.
    pub listed: bool,
}

/// "1 clip" or "3 clips".
pub(super) fn count(n: usize) -> String {
    format!("{n} clip{}", if n == 1 { "" } else { "s" })
}

/// Explorer's rules for a click with Ctrl or Shift. The open clip looks selected, so the first click adds to it.
fn select(marked: &mut HashSet<PathBuf>, clips: &[&Path], open: Option<&Path>, anchor: Option<&Path>, to: &Path, keys: Modifiers) {
    let at = |path: &Path| clips.iter().position(|c| *c == path);
    let Some(end) = at(to) else { return };
    if keys.shift {
        let start = anchor.and_then(at).or_else(|| open.and_then(at)).unwrap_or(end);
        if !keys.ctrl {
            marked.clear();
        }
        marked.extend(clips[start.min(end)..=start.max(end)].iter().map(|c| c.to_path_buf()));
        return;
    }
    if marked.is_empty() {
        marked.extend(open.filter(|o| at(o).is_some()).map(Path::to_path_buf));
        if open == Some(to) {
            return;
        }
    }
    if !marked.remove(to) {
        marked.insert(to.into());
    }
}

/// What the window says when sharing has ended.
fn outcome(total: usize, links: &[String], problem: Option<&str>) -> String {
    match (links, problem) {
        ([link], None) => format!("Link copied: {link}"),
        (_, None) => format!("{} links copied", links.len()),
        ([], Some(problem)) => format!("No links copied. {problem}"),
        (_, Some(problem)) => format!("Copied the links of {} out of {}. {problem}", links.len(), count(total)),
    }
}

impl App {
    /// A click on a clip in the list.
    pub(super) fn pick(&mut self, path: PathBuf, keys: Modifiers) {
        if keys.ctrl || keys.shift {
            // Only what can be seen, so a range never picks clips of a closed day.
            let clips: Vec<&Path> = self.clips.iter().filter(|c| !self.closed.contains_key(&c.day)).map(|c| &*c.path).collect();
            let open = self.open.as_ref().map(|o| &*o.path);
            select(&mut self.marked, &clips, open, self.anchor.as_deref(), &path, keys);
            if !keys.shift {
                self.anchor = Some(path);
            }
        } else if path.exists() {
            // A renamed clip has another path by now, so only one that is still there.
            self.marked.clear();
            self.anchor = Some(path.clone());
            self.load(path);
        }
    }

    /// The buttons for the selected clips, or how far sharing them is.
    pub(super) fn selection_bar(&mut self, ui: &mut Ui) {
        if self.job.as_ref().is_some_and(|j| j.listed) {
            return self.progress(ui);
        }
        if self.marked.is_empty() {
            return;
        }
        if button(ui, "", "clear", "Deselect the clips", false).on_hover_text("esc").clicked() {
            self.marked.clear();
            return;
        }
        let label = format!("share {}", count(self.marked.len()));
        let share = ui.add_enabled_ui(self.job.is_none(), |ui| button(ui, "", &label, &label, true)).inner;
        if share.on_hover_text("upload to Fireshare and copy the links").clicked() {
            self.share_marked(ui.ctx());
        }
    }

    /// Shares the selected clips in the order of the list.
    pub(super) fn share_marked(&mut self, ctx: &egui::Context) {
        let files = self.clips.iter().map(|c| &c.path).filter(|p| self.marked.contains(*p)).cloned().collect();
        self.share(ctx, files, true);
    }

    /// How the open clip is cut and mixed. `None` for any other clip.
    fn edit(&self, path: &Path) -> Option<Edit> {
        let o = self.open.as_ref().filter(|o| o.ready && o.path == path)?;
        Some(Edit { start: o.start, end: o.end, gains: o.tracks.iter().map(|t| if t.on { t.gain } else { 0.0 }).collect() })
    }

    /// Cuts and mixes the open clip into a file next to it.
    pub(super) fn export(&mut self, ctx: &egui::Context) {
        let Some(input) = self.open.as_ref().map(|o| o.path.clone()) else { return };
        let Some(edit) = self.edit(&input) else { return };
        let title = input.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let named = |n| input.with_file_name(if n == 1 { format!("{title} cut.mp4") } else { format!("{title} cut {n}.mp4") });
        let out = (1..).map(named).find(|p| !p.exists()).unwrap();
        self.start(ctx, vec![input.clone()], false, move |cancel, report| {
            let done = export::run(&beside("ffmpeg.exe"), &export::ENCODERS, &input, &out, &edit, cancel, |p| report("exporting".into(), p));
            Done::File(done.map(|()| out).map_err(|e| format!("{e:#}")))
        });
    }

    /// Uploads clips to Fireshare. The open one goes as it is cut and mixed now, the others whole.
    pub(super) fn share(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, listed: bool) {
        let base = self.config.fireshare.clone();
        if base.is_empty() {
            return self.message = "Add your Fireshare address in Settings first".into();
        }
        let token = match share::token::load() {
            Ok(token) => token,
            Err(e) => return self.message = format!("{e:#}"),
        };
        let clips: Vec<_> = files.iter().map(|path| (path.clone(), self.edit(path))).collect();
        let tracks = self.track_states.clone();
        self.start(ctx, files, listed, move |cancel, report| {
            let out = env::temp_dir().join(format!("rewind-share-{}.mp4", std::process::id()));
            let batch = share::Batch { base: &base, token: &token, ffmpeg: &beside("ffmpeg.exe"), encoders: &export::ENCODERS, tracks: &tracks, out: &out };
            Done::Links(batch.share(clips, cancel, report))
        });
    }

    fn start(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, listed: bool, work: impl FnOnce(&AtomicBool, &dyn Fn(String, f32)) -> Done + Send + 'static) {
        if self.job.is_some() {
            return self.message = "Wait for the export or upload to finish first".into();
        }
        self.message.clear();
        let (state, cancel) = (Arc::new(Mutex::new(State::default())), Arc::new(AtomicBool::new(false)));
        let (shared, stop, ctx) = (state.clone(), cancel.clone(), ctx.clone());
        let worker = thread::spawn(move || {
            let done = work(&stop, &|stage, progress| {
                let mut state = shared.lock().unwrap();
                (state.stage, state.progress) = (stage, progress);
                ctx.request_repaint();
            });
            shared.lock().unwrap().done = Some(done);
            ctx.request_repaint();
        });
        self.job = Some(Job { state, cancel, worker, files, listed });
    }

    /// Shows the result of a finished job, whichever page is open.
    pub(super) fn finish_job(&mut self, ctx: &egui::Context) {
        let Some(done) = self.job.as_ref().and_then(|j| j.state.lock().unwrap().done.take()) else { return };
        let total = self.job.take().map_or(0, |j| j.files.len());
        self.message = match done {
            Done::File(Ok(path)) => format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()),
            Done::File(Err(problem)) => format!("Not finished. {problem}"),
            Done::Links(share::Shared { links, problems }) => {
                problems.iter().for_each(|p| background::log(&format!("Not shared: {p}")));
                // What is left stays selected, so sharing again only tries those.
                for (path, _) in &links {
                    self.marked.remove(path);
                }
                let links: Vec<_> = links.into_iter().map(|(_, link)| link).collect();
                if !links.is_empty() {
                    ctx.copy_text(links.join("\n"));
                }
                outcome(total, &links, problems.first().map(|p| &**p))
            }
        };
        self.scan();
    }

    /// Whether a job still needs this clip. Says so if it does.
    pub(super) fn busy(&mut self, path: &Path) -> bool {
        let busy = self.job.as_ref().is_some_and(|j| j.files.iter().any(|f| f == path));
        if busy {
            self.message = "Wait for the export or upload to finish first".into();
        }
        busy
    }

    pub(super) fn progress(&self, ui: &mut Ui) {
        let Some(job) = &self.job else { return };
        if button(ui, "", "cancel", "Cancel", false).clicked() {
            job.cancel.store(true, Relaxed);
        }
        let state = job.state.lock().unwrap();
        let rect = ui.label(format!("{} {:>3.0}%", state.stage, state.progress * 100.0)).rect;
        ui.painter().hline(rect.x_range(), rect.bottom() + 2.0, Stroke::new(1.0, INK3));
        ui.painter().hline(rect.left()..=rect.left() + rect.width() * state.progress, rect.bottom() + 2.0, Stroke::new(1.0, ACCENT));
    }

    /// Waits, so ffmpeg is stopped and its unfinished file removed.
    pub(super) fn stop_job(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Relaxed);
            let _ = job.worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_select_like_explorer() {
        let clips = ["a", "b", "c", "d", "e"].map(Path::new);
        let (ctrl, shift) = (Modifiers::CTRL, Modifiers::SHIFT);
        let mut marked = HashSet::new();
        let mut click = |open: Option<&str>, anchor: Option<&str>, to: &str, keys| {
            select(&mut marked, &clips, open.map(Path::new), anchor.map(Path::new), Path::new(to), keys);
            let mut now: Vec<_> = marked.iter().map(|p| p.to_str().unwrap().to_owned()).collect();
            now.sort();
            now.concat()
        };
        assert_eq!(click(Some("a"), None, "c", ctrl), "ac");
        assert_eq!(click(Some("a"), Some("c"), "a", ctrl), "c");
        assert_eq!(click(Some("a"), Some("a"), "e", ctrl), "ce");
        assert_eq!(click(Some("a"), Some("e"), "d", shift), "de");
        assert_eq!(click(Some("a"), Some("b"), "a", ctrl | shift), "abde");
        assert_eq!(click(Some("b"), Some("gone"), "d", shift), "bcd");
        assert_eq!(click(None, None, "gone", ctrl), "bcd");
        for left in ["b", "c", "d"] {
            click(None, None, left, ctrl);
        }
        assert_eq!(click(Some("b"), None, "b", ctrl), "b");
    }

    #[test]
    fn outcomes_say_what_was_copied() {
        let links = |n: usize| vec!["https://x/w/1".to_owned(); n];
        assert_eq!(outcome(1, &links(1), None), "Link copied: https://x/w/1");
        assert_eq!(outcome(3, &links(3), None), "3 links copied");
        assert_eq!(outcome(1, &[], Some("Cancelled")), "No links copied. Cancelled");
        assert_eq!(outcome(5, &links(1), Some("Cancelled")), "Copied the links of 1 out of 5 clips. Cancelled");
    }
}
