//! WinEvents run on the tray thread. Only a settled change can wake a still capture.
use std::sync::{Mutex, mpsc::SyncSender};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromWindow},
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

static WAKE: Mutex<Option<SyncSender<()>>> = Mutex::new(None);
thread_local! { static TIMER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

pub(super) fn listen(sender: Option<SyncSender<()>>) {
    *WAKE.lock().unwrap() = sender;
}

pub(super) fn current() -> Option<HMONITOR> {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_invalid()
            || !IsWindowVisible(w).as_bool()
            || IsIconic(w).as_bool()
            || w == GetShellWindow()
            || w == GetDesktopWindow()
        {
            return None;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(w, &mut class);
        if matches!(
            super::wide(&class[..n as usize]).as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "WorkerW" | "MultitaskingViewFrame"
        ) {
            return None;
        }
        let m = MonitorFromWindow(w, MONITOR_DEFAULTTONULL);
        (!m.is_invalid()).then_some(m)
    }
}

#[derive(Default)]
pub(crate) struct Hooks(Vec<HWINEVENTHOOK>);

impl Hooks {
    pub fn enable(&mut self, enabled: bool) {
        if enabled == !self.0.is_empty() {
            return;
        }
        self.clear();
        if enabled {
            for event in [
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_MOVESIZEEND,
                EVENT_SYSTEM_MINIMIZEEND,
            ] {
                let hook = unsafe {
                    SetWinEventHook(
                        event,
                        event,
                        None,
                        Some(changed),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                };
                if hook.is_invalid() {
                    crate::background::log("Could not subscribe to a display focus event");
                } else {
                    self.0.push(hook);
                }
            }
        }
    }

    fn clear(&mut self) {
        for hook in self.0.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        self.clear();
    }
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // Reset a one-shot timer instead of reopening capture while Alt+Tab is cycling.
    unsafe {
        let old = TIMER.get();
        if old != 0 { let _ = KillTimer(None, old); }
        TIMER.set(SetTimer(None, 0, 120, Some(settled)));
    }
}

unsafe extern "system" fn settled(_: HWND, _: u32, timer: usize, _: u32) {
    if TIMER.get() != timer { return; }
    TIMER.set(0);
    unsafe { let _ = KillTimer(None, timer); }
    if let Some(sender) = WAKE.lock().unwrap().as_ref() {
        DIRTY.store(true, std::sync::atomic::Ordering::Release);
        let _ = sender.try_send(());
    }
}

pub(super) static DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

use std::time::{Duration, Instant};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool};

// A focus notification must neither encode a duplicate nor postpone an idle repeat.
pub(super) fn receive(
    wake: &std::sync::mpsc::Receiver<()>,
    pool: &Direct3D11CaptureFramePool,
    last: &mut Option<Direct3D11CaptureFrame>,
    deadline: &mut Instant,
) -> anyhow::Result<Option<i64>> {
    use std::sync::mpsc::RecvTimeoutError;
    match wake.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(()) => {
            let mut newest = None;
            while let Ok(frame) = pool.TryGetNextFrame() {
                if let Some(old) = newest.replace(frame) {
                    old.Close()?;
                }
            }
            if let Some(frame) = newest {
                let time = frame.SystemRelativeTime()?.duration;
                if let Some(old) = last.replace(frame) {
                    old.Close()?;
                }
                *deadline = Instant::now() + Duration::from_secs(1);
                return Ok(Some(time));
            }
        }
        Err(RecvTimeoutError::Timeout) => (),
        Err(RecvTimeoutError::Disconnected) => anyhow::bail!("Screen capture stopped"),
    }
    Ok(repeat_due(deadline, Instant::now()).then(super::now))
}

fn repeat_due(deadline: &mut Instant, now: Instant) -> bool {
    if now < *deadline {
        return false;
    }
    *deadline = now + Duration::from_secs(1);
    true
}

#[test]
fn notifications_neither_add_nor_starve_idle_frames() {
    let start = Instant::now();
    let mut deadline = start + Duration::from_secs(1);
    let frames: Vec<_> = (1..=30)
        .filter(|tick| repeat_due(&mut deadline, start + Duration::from_millis(tick * 100)))
        .collect();
    assert_eq!(frames, [10, 20, 30]);
}
