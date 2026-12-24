//! The always-running part: tray icon, hotkeys and the recorder. No UI toolkit is loaded here.

use crate::config::{self, Config, hotkey};
use crate::recorder::{Recorder, Recording};
use crate::video::Settings;
use anyhow::{Result, bail};
use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::{env, fs, process, thread, time::Duration};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// Sent to the background window with one of the commands below.
const COMMAND: u32 = WM_APP + 1;
const TRAY: u32 = WM_APP + 2;
const TAG_BASE: usize = 100;
pub const SAVE: usize = 1;
pub const RECORD: usize = 2;
pub const OPEN: usize = 3;
/// Reads the settings again. Capture only restarts if it has to.
pub const RELOAD: usize = 4;
pub const QUIT: usize = 5;
/// Answers with the `IS_` flags.
pub const STATUS: usize = 6;
/// Lets go of the hotkeys, so the settings page can record a new one. They come back by themselves a few seconds after the last call.
pub const RELEASE_KEYS: usize = 8;
/// Capture ended, which also ended any recording.
const CUT: usize = 7;
#[cfg(target_arch = "x86_64")]
pub(crate) const UPDATE_CHECK: usize = 9;
#[cfg(target_arch = "x86_64")]
pub(crate) const UPDATE_QUIT: usize = 10;
#[cfg(target_arch = "x86_64")]
pub(crate) const UPDATE_STATUS: usize = 11;
pub const IS_CAPTURING: isize = 1;
pub const IS_RECORDING: isize = 2;
/// Another program already uses one of the hotkeys.
pub const IS_KEY_TAKEN: isize = 4;

const CLASS: PCWSTR = w!("RewindBackground");

/// Asks the background process to do something. `None` if it is not running.
pub fn send(command: usize) -> Option<isize> {
    unsafe {
        let window = FindWindowW(CLASS, None).ok()?;
        Some(SendMessageW(window, COMMAND, Some(WPARAM(command)), None).0)
    }
}

pub fn log(message: &str) {
    let t = unsafe { GetLocalTime() };
    if let Ok(mut f) = fs::File::options().append(true).create(true).open(config::dir().join("rewind.log")) {
        let _ = writeln!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {message}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}

struct App {
    window: HWND,
    config: Config,
    recorder: Arc<Mutex<Arc<Recorder>>>,
    restart: mpsc::Sender<Config>,
    recording: Option<Recording>,
    key_taken: bool,
    focus: crate::video::focus::Hooks,
    taskbar_created: u32,
    #[cfg(target_arch = "x86_64")]
    update: crate::update::Check,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

pub fn run(show: bool) -> Result<()> {
    unsafe {
        let _only = CreateMutexW(None, true, w!("RewindBackground"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if show { send(OPEN); }
            return Ok(());
        }
        fs::create_dir_all(config::dir())?;
        let _ = fs::remove_file(config::dir().join("rewind.log"));
        let config = Config::load();
        config.save()?;

        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: instance.into(), lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&class);
        let window = CreateWindowExW(Default::default(), CLASS, w!("Rewind"), Default::default(), 0, 0, 0, 0, None, None, Some(instance.into()), None)?;

        let recorder = Arc::new(Mutex::new(Arc::new(Recorder::new(config.fps, config.seconds))));
        let (restart, settings) = mpsc::channel();
        let shared = recorder.clone();
        thread::spawn(move || keep_capturing(&shared, settings));
        let mut app = App {
            window, config, recorder, restart, recording: None, key_taken: false, focus: Default::default(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            #[cfg(target_arch = "x86_64")]
            update: Default::default(),
        };
        app.apply();
        app.capture();
        app.show_icon(NIM_ADD);
        APP.with(|a| a.replace(Some(app)));
        if show { open_review(false); }
        #[cfg(target_arch = "x86_64")]
        {
            SetTimer(Some(window), UPDATE_CHECK, 15_000, None);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
        Ok(())
    }
}

/// Restarts capture whenever it ends: new settings, a changed display, or a graphics driver reset.
fn keep_capturing(shared: &Mutex<Arc<Recorder>>, settings: mpsc::Receiver<Config>) {
    let Ok(mut c) = settings.recv() else { return };
    loop {
        let recorder = shared.lock().unwrap().clone();
        let video = Settings { monitor: c.monitor.clone(), fps: c.fps, bitrate: c.mbps * 1_000_000 };
        if let Err(e) = recorder.run(&video, &c.audio) {
            log(&format!("Capture stopped: {e:#}"));
            send(CUT);
        }
        match settings.recv_timeout(Duration::from_secs(3)) {
            Ok(new) => c = settings.try_iter().last().unwrap_or(new),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl App {
    fn release_keys(&self) {
        for id in [SAVE, RECORD, OPEN].into_iter().chain(TAG_BASE..TAG_BASE + self.config.tags.len()) {
            let _ = unsafe { UnregisterHotKey(Some(self.window), id as i32) };
        }
    }

    fn register_keys(&mut self) {
        self.release_keys();
        let _ = unsafe { KillTimer(Some(self.window), RELEASE_KEYS) };
        let c = &self.config;
        self.key_taken = false;
        let tagged = c.tags.iter().enumerate().map(|(i, tag)| (TAG_BASE + i, &tag.key));
        for (id, key) in [(SAVE, &c.save_key), (RECORD, &c.record_key), (OPEN, &c.open_key)].into_iter().chain(tagged) {
            unsafe {
                if let Some((modifiers, code)) = hotkey(key)
                    && let Err(e) = RegisterHotKey(Some(self.window), id as i32, HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT, code)
                {
                    log(&format!("{key} is not available: {e}"));
                    self.key_taken = true;
                }
            }
        }
    }

    /// Puts the settings into effect that do not touch capture.
    fn apply(&mut self) {
        self.focus.enable(self.config.monitor == crate::video::FOLLOW);
        self.register_keys();
        if let Err(e) = set_autostart(self.config.autostart) {
            log(&format!("Could not change startup: {e:#}"));
        }
    }

    /// Starts capture with the current settings and an empty buffer.
    fn capture(&self) {
        let c = &self.config;
        let old = std::mem::replace(&mut *self.recorder.lock().unwrap(), Arc::new(Recorder::new(c.fps, c.seconds)));
        old.stop();
        let _ = self.restart.send(c.clone());
    }

    fn command(&mut self, command: usize) -> isize {
        match command {
            SAVE | TAG_BASE.. => {
                let prefix = if command == SAVE { "Replay".to_owned() }
                    else if let Some(tag) = self.config.tags.get(command - TAG_BASE) { tag.prefix() }
                    else { return 0 };
                let recorder = self.recorder.lock().unwrap().clone();
                let saving = recorder.save_replay(self.clip_path(&prefix));
                report(Some(self.config.replay_sound.clone()), move || recorder.finish(saving?));
            }
            RECORD => match self.recording.take() {
                Some(recording) => {
                    let recorder = self.recorder.lock().unwrap().clone();
                    report(None, move || recorder.finish(recording));
                }
                None => match self.recorder.lock().unwrap().start_recording(self.clip_path("Recording")) {
                    Ok(r) => {
                        self.recording = Some(r);
                        let _ = unsafe { MessageBeep(MB_OK) };
                    }
                    Err(e) => report(None, || Err(e)),
                },
            },
            CUT => {
                if let Some(recording) = self.recording.take() {
                    let recorder = self.recorder.lock().unwrap().clone();
                    report(None, move || {
                        let path = recorder.finish(recording)?;
                        bail!("Capture was interrupted, so the recording ends early: {}", path.display())
                    });
                }
            }
            OPEN => open_review(false),
            RELOAD => {
                let new = Config::load();
                let same = new.same_capture(&self.config);
                // Close a running recording first instead of cutting it off.
                if !same && self.recording.is_some() {
                    self.command(RECORD);
                }
                self.release_keys(); // release removed rows while their IDs are still known
                self.config = new;
                self.apply();
                if !same {
                    self.capture();
                }
            }
            RELEASE_KEYS => {
                self.release_keys();
                unsafe { SetTimer(Some(self.window), RELEASE_KEYS, 3000, None) };
            }
            #[cfg(target_arch = "x86_64")]
            UPDATE_CHECK => { self.update.start(); return self.update.state(); }
            #[cfg(target_arch = "x86_64")]
            UPDATE_STATUS => {
                let state = self.update.state();
                return if state == 4 && (self.recording.is_some() || WRITERS.load(Relaxed) != 0) { 6 } else { state };
            }
            #[cfg(target_arch = "x86_64")]
            UPDATE_QUIT if self.recording.is_none() && WRITERS.load(Relaxed) == 0 => {
                if let Err(e) = self.update.install() {
                    log(&format!("Update failed: {e:#}"));
                    self.update.failed();
                } else {
                    self.command(QUIT);
                    return 1;
                }
                return 0;
            }
            #[cfg(target_arch = "x86_64")]
            UPDATE_QUIT => return 0,
            QUIT => {
                if let Some(r) = self.recording.take() {
                    let recorder = self.recorder.lock().unwrap().clone();
                    if let Err(e) = recorder.finish(r) {
                        log(&format!("{e:#}"));
                    }
                }
                self.show_icon(NIM_DELETE);
                unsafe { PostQuitMessage(0) };
            }
            _ => {}
        }
        if matches!(command, RECORD | RELOAD | CUT) {
            self.show_icon(NIM_MODIFY);
        }
        let capturing = self.recorder.lock().unwrap().held() > 0;
        [(capturing, IS_CAPTURING), (self.recording.is_some(), IS_RECORDING), (self.key_taken, IS_KEY_TAKEN)]
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, flag)| flag)
            .sum()
    }

    fn clip_path(&self, kind: &str) -> PathBuf {
        let t = unsafe { GetLocalTime() };
        let name = format!("{kind} {:04}-{:02}-{:02} {:02}-{:02}-{:02}.mp4", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
        self.config.folder.join(name)
    }

    fn show_icon(&self, action: NOTIFY_ICON_MESSAGE) {
        let recording = self.recording.is_some();
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: icon(recording),
            ..Default::default()
        };
        let tip = if recording { "Rewind: recording" } else { "Rewind" };
        data.szTip.iter_mut().zip(tip.encode_utf16()).for_each(|(a, b)| *a = b);
        unsafe {
            let _ = Shell_NotifyIconW(action, &data);
            let _ = DestroyIcon(data.hIcon);
        }
    }
}

static WRITERS: AtomicUsize = AtomicUsize::new(0);

/// Finishes a clip off the window's thread, then says how it went with a sound.
fn report(replay: Option<Option<PathBuf>>, finish: impl FnOnce() -> Result<PathBuf> + Send + 'static) {
    WRITERS.fetch_add(1, Relaxed);
    thread::spawn(move || {
        let done = finish();
        WRITERS.fetch_sub(1, Relaxed);
        match &done {
            Ok(path) => log(&format!("Saved {}", path.display())),
            Err(e) => log(&format!("Not saved: {e:#}")),
        }
        if done.is_ok() && let Some(sound) = replay {
            if !play_alert(sound.as_deref()) {
                log("Custom sound unavailable; using hitmarker");
                play_alert(None);
            }
            return;
        }
        let _ = unsafe { MessageBeep(if done.is_ok() { MB_ICONASTERISK } else { MB_ICONERROR }) };
    });
}

pub(crate) fn play_alert(path: Option<&std::path::Path>) -> bool {
    use windows::Win32::Media::Audio::{PlaySoundA, PlaySoundW, SND_ASYNC, SND_FILENAME, SND_MEMORY, SND_NODEFAULT};
    use windows::core::PCSTR;
    const CLICK: &[u8] = include_bytes!("hitmarker.wav");
    // The built-in WAV has static storage for the entire asynchronous playback.
    unsafe {
        match path {
            Some(file) => PlaySoundW(&HSTRING::from(file), None, SND_FILENAME | SND_ASYNC | SND_NODEFAULT),
            None => PlaySoundA(PCSTR(CLICK.as_ptr()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT),
        }.as_bool()
    }
}

/// The app's mark, a ring with a dot, as 32x32 pixels in the given channel order plus alpha.
pub fn mark(color: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(32 * 32 * 4);
    for i in 0..32 * 32 {
        let (x, y) = ((i % 32) as f32 - 15.5, (i / 32) as f32 - 15.5);
        let r = x.hypot(y);
        let cover = |edge: f32| (edge - r + 0.5).clamp(0.0, 1.0);
        let alpha = cover(14.5) - cover(11.0) + cover(6.0);
        pixels.extend(color);
        pixels.push((alpha * 255.0) as u8);
    }
    pixels
}

/// Red while recording.
fn icon(recording: bool) -> HICON {
    let pixels = mark(if recording { [0x4D, 0x4D, 0xFF] } else { [0xFF; 3] }); // BGR
    let mask = [0u8; 32 * 32 / 8];
    unsafe { CreateIcon(None, 32, 32, 1, 32, mask.as_ptr(), pixels.as_ptr()).unwrap_or_default() }
}

fn set_autostart(on: bool) -> Result<()> {
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    unsafe {
        if on {
            let command = HSTRING::from(format!("\"{}\" --background", env::current_exe()?.display()));
            let size = (command.len() as u32 + 1) * 2;
            RegSetKeyValueW(HKEY_CURRENT_USER, key, w!("Rewind"), REG_SZ.0, Some(command.as_ptr() as *const _), size).ok()?;
        } else {
            let gone = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, w!("Rewind"));
            if gone != ERROR_FILE_NOT_FOUND {
                gone.ok()?;
            }
        }
    }
    Ok(())
}

fn open_review(toggle: bool) {
    if !crate::review::present(toggle)
        && let Err(e) = env::current_exe().and_then(|exe| process::Command::new(exe).arg("review").spawn())
    {
        log(&format!("Could not open the reviewer: {e}"));
    }
}

fn menu(window: HWND, recording: bool, update_items: impl FnOnce(HMENU) -> Result<()>) -> Result<usize> {
    unsafe {
        let menu = CreatePopupMenu()?;
        AppendMenuW(menu, MF_STRING, OPEN, w!("Open Rewind"))?;
        AppendMenuW(menu, MF_STRING, SAVE, w!("Save replay"))?;
        AppendMenuW(menu, MF_STRING, RECORD, if recording { w!("Stop recording") } else { w!("Start recording") })?;
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        update_items(menu)?;
        AppendMenuW(menu, MF_STRING, QUIT, w!("Quit"))?;
        let mut at = POINT::default();
        GetCursorPos(&mut at)?;
        let _ = SetForegroundWindow(window); // or the menu stays open after clicking elsewhere
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, at.x, at.y, None, window, None).0 as usize;
        DestroyMenu(menu)?;
        if picked == 0 {
            bail!("nothing picked");
        }
        Ok(picked)
    }
}

/// `None` while another message is being handled, which can happen inside the tray menu.
fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        #[cfg(target_arch = "x86_64")]
        WM_HOTKEY if matches!(w.0, UPDATE_CHECK | UPDATE_QUIT | UPDATE_STATUS) => return LRESULT(0),
        WM_HOTKEY if w.0 == OPEN => open_review(true),
        COMMAND | WM_HOTKEY => return LRESULT(with_app(|a| a.command(w.0)).unwrap_or(0)),
        WM_TIMER if w.0 == RELEASE_KEYS => drop(with_app(|a| a.register_keys())),
        #[cfg(target_arch = "x86_64")]
        WM_TIMER if w.0 == UPDATE_CHECK => {
            unsafe { SetTimer(Some(window), UPDATE_CHECK, 6 * 60 * 60 * 1000, None) };
            let _ = with_app(|a| a.update.start());
        }
        TRAY if l.0 as u32 == WM_LBUTTONUP => drop(with_app(|a| a.command(OPEN))),
        TRAY if l.0 as u32 == WM_RBUTTONUP => {
            let recording = with_app(|a| a.recording.is_some()).unwrap_or(false);
            let add = |menu| {
                #[cfg(target_arch = "x86_64")]
                if let Some((label, ready)) = with_app(|a| a.update.menu()) {
                    let flags = if ready && (recording || WRITERS.load(Relaxed) != 0) { MF_STRING | MF_GRAYED } else { MF_STRING };
                    unsafe { AppendMenuW(menu, flags, if ready { UPDATE_QUIT } else { UPDATE_CHECK }, &HSTRING::from(label))? };
                }
                let _ = menu;
                Ok(())
            };
            if let Ok(picked) = menu(window, recording, add) {
                with_app(|a| a.command(picked));
            }
        }
        // Windows is shutting down or signing out: close the recording's file.
        WM_ENDSESSION if w.0 != 0 => drop(with_app(|a| a.command(QUIT))),
        _ => {
            // Explorer restarted and lost the icon.
            if with_app(|a| message == a.taskbar_created).unwrap_or(false) {
                with_app(|a| a.show_icon(NIM_ADD));
            }
            return unsafe { DefWindowProcW(window, message, w, l) };
        }
    }
    LRESULT(0)
}
