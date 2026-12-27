//! The clip window: pick a clip, trim it, balance its tracks, export. Runs as its own process and exits when closed.

use crate::background;
use crate::config::Config;
use crate::player::Player;
use crate::share;
use crate::theme;
use crate::{audio, media, tags};
use anyhow::{Context, Result, anyhow};
use eframe::egui::{self, Align, Key, Layout, Rect, Ui, ViewportCommand};
use eframe::glow::{self, HasContext};
use std::collections::HashSet;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};
use std::{env, fs};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::core::{PCWSTR, w};

mod clips;
mod days;
mod files;
mod jobs;
mod settings;
mod timeline;
mod window;
pub(crate) use window::present;

use clips::Thumbs;
use settings::KeyRecorder;
use timeline::Drag;

/// Finds the window, so it has to be unlike any other.
const TITLE: PCWSTR = w!("Rewind clips");

pub fn run() -> Result<()> {
    if present(false) { return Ok(()); }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1080.0, 660.0]).with_min_inner_size([930.0, 460.0]).with_transparent(true).with_decorations(false).with_taskbar(true),
        // The driver's own waiting halves the frame rate on some setups, so `ui` waits for Windows instead.
        glow_options: eframe::egui_glow::GlowConfiguration { vsync: false, ..Default::default() },
        ..Default::default()
    };
    eframe::run_native(&unsafe { TITLE.to_string() }?, options, Box::new(|cc| Ok(Box::new(App::new(cc)?)))).map_err(|e| anyhow!("{e}"))
}

impl Open {
    fn select(&mut self, start: f64, end: f64) {
        self.end = end.clamp(self.frame.min(self.length), self.length);
        self.start = start.clamp(0.0, (self.end - self.frame).max(0.0));
    }
}

/// A file installed next to the program.
fn beside(name: &str) -> PathBuf {
    env::current_exe().unwrap_or_default().with_file_name(name)
}

struct Clip {
    path: PathBuf,
    name: tags::Name,
    /// The day it is listed under and its place there, like "2026-12-24" and "21:00".
    day: String,
    time: String,
    size: u64,
    modified: SystemTime,
}

struct Track {
    name: String,
    gain: f32,
    on: bool,
    /// Our own full mix, which only exists for other players. The separate tracks replace it here.
    hidden: bool,
}

struct Open {
    path: PathBuf,
    title: String,
    /// Picture size, frame rate and bitrate.
    facts: String,
    aspect: f32,
    /// Pixels in each line of the picture.
    width: f32,
    /// The part of the picture being shown, smaller when zoomed in.
    view: Rect,
    /// Loudness of each audio track, filled in while the file is read.
    waves: Arc<Mutex<Vec<Vec<f32>>>>,
    ready: bool,
    length: f64,
    frame: f64,
    start: f64,
    end: f64,
    tracks: Vec<Track>,
}

struct App {
    config: Config,
    draft: Config, // settings being edited
    has_token: bool,
    in_settings: bool,
    full: bool,
    hwnd: windows::Win32::Foundation::HWND,
    backdrop_pending: bool,
    key_recorder: Option<KeyRecorder>,
    /// A folder being picked in Explorer's dialog.
    folder: Option<mpsc::Receiver<PathBuf>>,
    sound_file: Option<mpsc::Receiver<PathBuf>>,
    thumbs: Thumbs,
    token: String,         // a new upload token being entered
    monitors: Vec<(String, String)>,
    devices: Vec<audio::Device>,
    clips: Vec<Clip>,
    closed: days::Closed,
    renaming: Option<files::Rename>,
    /// Clips selected with Ctrl or Shift.
    marked: HashSet<PathBuf>,
    /// Where a selection with Shift starts.
    anchor: Option<PathBuf>,
    /// Messages from calls to Windows on other threads.
    said: (mpsc::Sender<String>, mpsc::Receiver<String>),
    player: Option<Player>,
    track_states: std::collections::BTreeMap<String, bool>,
    gl: Arc<glow::Context>,
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    /// Size of the picture in the texture.
    drawn: (i32, i32),
    texture_id: Option<egui::TextureId>,
    open: Option<Open>,
    drag: Option<Drag>,
    job: Option<jobs::Job>,
    status: Option<isize>,
    checked: f64,
    message: String,
    /// What the pointer can do where it is now.
    hint: &'static str,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Result<Self> {
        theme::apply(&cc.egui_ctx);
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::Win32(handle) = cc.window_handle()?.as_raw() else { return Err(anyhow!("Missing Windows handle")) };
        let hwnd = windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _);
        if let Err(e) = window::decorate(hwnd) { background::log(&format!("Window icon: {e}")); }
        let gl = cc.gl.clone().context("OpenGL is not available")?;
        let player = window::player(cc).map_err(|err| background::log(&format!("Playback unavailable: {err:#}"))).ok();
        let (texture, framebuffer) = unsafe {
            (gl.create_texture().map_err(|e| anyhow!(e))?, gl.create_framebuffer().map_err(|e| anyhow!(e))?)
        };
        let config = Config::load();
        let mut app = Self {
            draft: config.clone(),
            config,
            has_token: share::token::load().is_ok(),
            in_settings: false,
            full: false,
            hwnd, backdrop_pending: true,
            key_recorder: None,
            folder: None,
            sound_file: None,
            thumbs: Thumbs::new(&cc.egui_ctx),
            token: String::new(),
            monitors: Vec::new(),
            devices: Vec::new(),
            clips: Vec::new(),
            renaming: None,
            marked: HashSet::new(),
            anchor: None,
            said: mpsc::channel(),
            player,
            track_states: window::load_states("track-states.json"),
            closed: window::load_states(days::FILE),
            gl,
            texture,
            framebuffer,
            drawn: (0, 0),
            texture_id: None,
            open: None,
            drag: None,
            job: None,
            status: None,
            checked: f64::MIN,
            message: String::new(),
            hint: "",
        };
        app.scan();
        if let Some(newest) = app.clips.first().map(|c| c.path.clone()) {
            app.load(newest);
        }
        Ok(app)
    }

    fn scan(&mut self) {
        let files = fs::read_dir(&self.config.folder).into_iter().flatten().flatten();
        self.clips = files
            .filter_map(|f| {
                let (path, info) = (f.path(), f.metadata().ok()?);
                let kind = path.extension()?.to_str()?.to_lowercase();
                (info.is_file() && matches!(&*kind, "mp4" | "mkv" | "mov" | "webm" | "m4v") && !path.to_str()?.ends_with(".part.mp4")).then(|| {
                    let name = tags::Name::read(&path.file_stem().unwrap_or_default().to_string_lossy());
                    // A clip with another name goes by when its file was made.
                    let (day, time) = name.day.clone().map_or_else(|| days::local(info.last_write_time()), |day| (day, name.title.clone()));
                    Clip {
                        day,
                        time,
                        name,
                        size: info.len(),
                        modified: info.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        path,
                    }
                })
            })
            .collect();
        days::sort(&mut self.clips);
        self.marked.retain(|p| self.clips.iter().any(|c| c.path == *p));
    }

    fn load(&mut self, path: PathBuf) {
        let Some(p) = &self.player else { return };
        let _ = p.set("pause", "yes");
        // The last clip's mix may name tracks this one lacks.
        let _ = p.set("lavfi-complex", "");
        let _ = p.set("ab-loop-a", "no");
        let _ = p.set("ab-loop-b", "no");
        self.message = p.load(&path).err().map(|e| format!("Could not open the clip: {e:#}")).unwrap_or_default();
        let title = tags::Name::read(&path.file_stem().unwrap_or_default().to_string_lossy()).heading();
        self.open = Some(Open {
            path,
            title,
            facts: String::new(),
            aspect: 16.0 / 9.0,
            width: 0.0,
            view: clips::ALL,
            waves: Arc::default(),
            ready: false,
            length: 0.0,
            frame: 1.0 / 60.0,
            start: 0.0,
            end: 0.0,
            tracks: Vec::new(),
        });
    }

    /// Fills in the clip's length and tracks once the player knows them.
    fn on_loaded(&mut self, ctx: &egui::Context) {
        let (Some(p), Some(o)) = (&self.player, &mut self.open) else { return };
        let same = p.get("path").is_some_and(|now| Path::new(&now) == o.path);
        let (false, true, Some(length), Some(_)) = (o.ready, same, p.number("duration"), p.number("time-pos")) else { return };
        o.ready = true;
        o.length = length;
        o.end = length;
        o.frame = 1.0 / p.number("container-fps").filter(|f| *f > 0.0).unwrap_or(60.0);
        let list: serde_json::Value = p.get("track-list").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let audio = list.as_array().into_iter().flatten().filter(|t| t["type"] == "audio");
        let named = |(i, t): (usize, &serde_json::Value)| media::track_name(i, t["metadata"]["handler_name"].as_str(), t["title"].as_str());
        let names: Vec<String> = audio.enumerate().map(named).collect();
        let (mix, on) = (media::starts_with_mix(&names), media::heard(&names, &self.track_states));
        o.tracks = names.into_iter().zip(on).enumerate().map(|(i, (name, on))| Track { name, gain: 1.0, on, hidden: mix && i == 0 }).collect();
        let (width, height) = (p.number("width").unwrap_or(16.0), p.number("height").unwrap_or(9.0));
        o.aspect = (width / height) as f32;
        o.width = width as f32;
        let bytes = fs::metadata(&o.path).map_or(0, |m| m.len()) as f64;
        o.facts = format!("{width} x {height}   {:.0} fps   {:.0} Mbps", 1.0 / o.frame, bytes * 8.0 / 1e6 / length);
        timeline::read_waves(ctx, o);
        self.mix();
        // The first mix makes mpv skip to the second keyframe. Opening the clip again with the mix set starts at 0.
        if let (Some(p), Some(o)) = (&self.player, &self.open) {
            let _ = p.load(&o.path);
        }
    }

    fn mix(&mut self) {
        let (Some(p), Some(o)) = (&self.player, &self.open) else { return };
        let heard: Vec<_> = o.tracks.iter().zip(1..).filter(|(t, _)| t.on && t.gain > 0.0).collect();
        let mut graph: String = heard.iter().map(|(t, id)| format!("[aid{id}]volume={:.3}[a{id}];", t.gain)).collect();
        heard.iter().for_each(|(_, id)| graph += &format!("[a{id}]"));
        graph += &format!("amix=inputs={}:normalize=0,alimiter=level=0:latency=1[ao]", heard.len());
        let done = if heard.is_empty() { p.set("lavfi-complex", "").and_then(|()| p.set("aid", "no")) } else { p.set("lavfi-complex", &graph) };
        if let Err(e) = done {
            self.message = format!("Could not mix the tracks: {e:#}");
        }
    }

    fn seek(&self, to: f64, exact: bool) {
        if let Some(p) = &self.player {
            p.seek(to, exact);
        }
    }

    fn set_trim(&mut self, start: f64, end: f64) {
        let (Some(p), Some(o)) = (&self.player, &mut self.open) else { return };
        o.select(start, end);
        let whole = o.start <= 0.0 && o.end >= o.length;
        for (name, at) in [("ab-loop-a", o.start), ("ab-loop-b", o.end)] {
            let _ = p.post(&["set", name, &if whole { "no".into() } else { format!("{at:.6}") }]);
        }
    }

    fn has_selection(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.start > 0.0 || o.end < o.length)
    }

    fn position(&self) -> f64 {
        self.drag.as_ref().map(|d| d.at).or_else(|| Some(self.player.as_ref()?.position())).unwrap_or(0.0)
    }

    fn pause(&self, on: bool) {
        let _ = self.player.as_ref().map(|p| p.post(&["set", "pause", if on { "yes" } else { "no" }]));
    }

    fn set_full(&mut self, ctx: &egui::Context, on: bool) {
        self.full = on;
        self.backdrop_pending = !on;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        // Also updates the window's shadow, which would leave a gap of one pixel at the top of the screen.
        ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
    }

    fn paused(&self) -> bool {
        self.player.as_ref().and_then(|p| p.get("pause")).as_deref() != Some("no")
    }

    fn toggle_play(&self) {
        if let Some(p) = &self.player {
            if p.get("eof-reached").as_deref() == Some("yes") {
                self.seek(0.0, true);
            }
            self.pause(p.get("pause").as_deref() == Some("no"));
        }
    }

    /// Moves by some seconds. Single frames also pause, or they would be gone at once.
    fn jump(&self, by: f64) {
        if by.abs() < 1.0 {
            self.pause(true);
        }
        self.seek((self.position() + by).max(0.0), true);
    }

    fn step(&mut self, below: bool) {
        let open = self.open.as_ref().map(|o| &*o.path);
        if let Some(path) = days::neighbour(&self.clips, &self.closed, open, below) {
            self.load(path);
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.in_settings {
            return;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        if pressed(Key::F) || pressed(Key::F11) || (self.full && pressed(Key::Escape)) {
            self.set_full(ctx, !self.full);
        } else if pressed(Key::Escape) && !egui::Popup::is_any_open(ctx) {
            self.marked.clear();
        }
        // Space also presses the focused button, so leave it to that one.
        if pressed(Key::Space) && ctx.memory(|m| m.focused().is_none()) {
            self.toggle_play();
        }
        let Some(frame) = self.open.as_ref().filter(|o| o.ready).map(|o| o.frame) else { return };
        for (key, by) in [(Key::Comma, -frame), (Key::Period, frame), (Key::ArrowLeft, -5.0), (Key::ArrowRight, 5.0)] {
            if pressed(key) {
                self.jump(by);
            }
        }
        if pressed(Key::I) {
            self.start_here();
        }
        if pressed(Key::O) {
            self.end_here();
        }
        if pressed(Key::ArrowDown) {
            self.step(true);
        }
        if pressed(Key::ArrowUp) {
            self.step(false);
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        // The draft, so moving the slider shows the result.
        theme::ground(self.draft.translucency).to_normalized_gamma_f32()
    }

    /// Keys pressed for a new shortcut should not do anything else.
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        if self.key_recorder.is_some() {
            raw.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if std::mem::take(&mut self.backdrop_pending) && let Err(e) = window::backdrop(self.hwnd) {
            background::log(&format!("Window blur: {e}"));
        }
        let _ = unsafe { DwmFlush() }; // at most one frame for each one Windows shows
        if let Some(p) = &self.player {
            p.update();
        }
        self.on_loaded(&ctx);
        self.finish_job(&ctx);
        if let Ok(message) = self.said.1.try_recv() {
            self.message = message;
            self.scan();
        }
        self.keys(&ctx);
        let (time, focused) = ctx.input(|i| (i.time, i.focused));
        if focused {
            if time - self.checked >= 1.0 {
                self.checked = time;
                self.status = background::send(background::STATUS);
                // A replay saved while the window is open shows up by itself.
                self.scan();
            }
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if self.full {
            return self.full_view(ui, frame);
        }
        let bar = egui::Frame::new().inner_margin(egui::Margin { left: 8, ..Default::default() });
        egui::Panel::top("top").exact_size(27.0).show_separator_line(false).frame(bar).show(ui, |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.top_line(ui));
        });
        let bottom = egui::Panel::bottom("bottom").exact_size(23.0).show_separator_line(false).frame(egui::Frame::new());
        let bottom = bottom.show(ui, |ui| ui.max_rect()).inner;
        // Room above each pane for the title set into its edge.
        let page = egui::Frame::new().inner_margin(egui::Margin { left: 8, right: 8, top: 9, bottom: 8 });
        if self.in_settings {
            egui::CentralPanel::default().frame(page).show(ui, |ui| self.settings(ui));
        } else {
            let list = egui::Panel::left("clips").exact_size(310.0).resizable(false).show_separator_line(false);
            list.frame(page.inner_margin(egui::Margin { right: 0, ..page.inner_margin })).show(ui, |ui| self.list(ui));
            egui::CentralPanel::default().frame(page).show(ui, |ui| self.viewer(ui, frame));
        }
        // Last, because it shows what the pointer is over.
        self.bottom_line(ui, bottom);
        self.edges(&ctx);
    }

    fn on_exit(&mut self, _: Option<&glow::Context>) {
        self.stop_job();
        self.player = None; // while the OpenGL context still exists
    }
}

fn time_text(t: f64) -> String {
    let hundredths = (t.max(0.0) * 100.0).round() as u64;
    format!("{}:{:02}.{:02}", hundredths / 6000, hundredths / 100 % 60, hundredths % 100)
}

fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 1000.0 { format!("{:.1} GB", mb / 1000.0) } else { format!("{mb:.0} MB") }
}
