#![windows_subsystem = "windows"]

/// Asks RivaTuner not to draw its statistics over our windows (see build.rs).
#[cfg(windows)]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static RTSSHooksCompatibility: u32 = 0;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use rewind::background;
    use windows::{core::w, Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID};
    // Explorer groups the launcher, clip window and installed shortcut by this ID.
    if let Err(e) = unsafe { SetCurrentProcessExplicitAppUserModelID(w!("Rewind.Desktop")) } {
        background::log(&format!("Taskbar identity: {e}"));
    }
    let done = match std::env::args().nth(1).as_deref() {
        Some("save") => { background::send(background::SAVE); Ok(()) },
        Some("record") => { background::send(background::RECORD); Ok(()) },
        Some("quit") => { background::send(background::QUIT); Ok(()) },
        Some("review") => rewind::review::run(),
        Some("--background") => background::run(false),
        _ => background::run(true),
    };
    if let Err(e) = &done {
        background::log(&format!("{e:#}"));
    }
    done
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Rewind runs on Windows");
}
