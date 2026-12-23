//! Playback through libmpv, loaded at run time so the background process never touches it.

use anyhow::{Context, Result, bail};
use libloading::Library;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

type Handle = *mut c_void;
pub type GlLoader = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;
type Repaint = Box<dyn Fn() + Send + Sync>;

// Values from mpv's render.h and render_gl.h.
const API_TYPE: c_int = 1;
const OPENGL_INIT: c_int = 2;
const OPENGL_FBO: c_int = 3;
const BLOCK_FOR_TARGET_TIME: c_int = 12;
const HAS_FRAME: u64 = 1;
// From client.h.
const STRING: c_int = 1;
const NO_EVENT: c_int = 0;
const COMMAND_REPLY: c_int = 5;
const PLAYBACK_RESTART: c_int = 21;
const PROPERTY_CHANGE: c_int = 22;

/// Values mpv reports by itself. Asking for one waits until mpv has finished what it is doing, such as a seek.
const WATCHED: [&str; 6] = ["speed", "path", "duration", "time-pos", "pause", "eof-reached"];

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct GlInit {
    load: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    context: *mut c_void,
}

#[repr(C)]
struct Fbo {
    id: c_int,
    width: c_int,
    height: c_int,
    format: c_int,
}

#[repr(C)]
struct Event {
    kind: c_int,
    error: c_int,
    request: u64,
    data: *mut c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

unsafe extern "C" fn load_gl(loader: *mut c_void, name: *const c_char) -> *mut c_void {
    unsafe { (*(loader as *const GlLoader))(CStr::from_ptr(name)) as *mut _ }
}

/// Called by mpv for a new picture or a new event.
unsafe extern "C" fn wake(repaint: *mut c_void) {
    unsafe { (*(repaint as *const Repaint))() }
}

struct Api {
    set_option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    command_async: unsafe extern "C" fn(Handle, u64, *const *const c_char) -> c_int,
    observe: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    next_event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    on_event: unsafe extern "C" fn(Handle, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    free: unsafe extern "C" fn(*mut c_void),
    error: unsafe extern "C" fn(c_int) -> *const c_char,
    destroy: unsafe extern "C" fn(Handle),
    render_create: unsafe extern "C" fn(*mut Handle, Handle, *mut Param) -> c_int,
    render_on_update: unsafe extern "C" fn(Handle, unsafe extern "C" fn(*mut c_void), *mut c_void),
    render_update: unsafe extern "C" fn(Handle) -> u64,
    render_draw: unsafe extern "C" fn(Handle, *mut Param) -> c_int,
    render_free: unsafe extern "C" fn(Handle),
    _library: Library,
}

pub struct Player {
    api: Api,
    mpv: Handle,
    render: Handle,
    repaint: Option<Box<Repaint>>, // mpv keeps a pointer to it
    watched: RefCell<HashMap<String, Option<String>>>,
    /// Where the running seek goes, and the one to do after it. Each replaces the last, so they never queue up.
    seeking: Cell<Option<f64>>,
    wanted: Cell<Option<(f64, bool)>>,
}

impl Player {
    pub fn new(dll: &Path, options: &[(&str, &str)]) -> Result<Self> {
        unsafe {
            let l = Library::new(dll).with_context(|| format!("Could not load {}", dll.display()))?;
            let create: unsafe extern "C" fn() -> Handle = *l.get(b"mpv_create")?;
            let initialize: unsafe extern "C" fn(Handle) -> c_int = *l.get(b"mpv_initialize")?;
            let api = Api {
                set_option: *l.get(b"mpv_set_option_string")?,
                set_property: *l.get(b"mpv_set_property_string")?,
                get_property: *l.get(b"mpv_get_property_string")?,
                command: *l.get(b"mpv_command")?,
                command_async: *l.get(b"mpv_command_async")?,
                observe: *l.get(b"mpv_observe_property")?,
                next_event: *l.get(b"mpv_wait_event")?,
                on_event: *l.get(b"mpv_set_wakeup_callback")?,
                free: *l.get(b"mpv_free")?,
                error: *l.get(b"mpv_error_string")?,
                destroy: *l.get(b"mpv_terminate_destroy")?,
                render_create: *l.get(b"mpv_render_context_create")?,
                render_on_update: *l.get(b"mpv_render_context_set_update_callback")?,
                render_update: *l.get(b"mpv_render_context_update")?,
                render_draw: *l.get(b"mpv_render_context_render")?,
                render_free: *l.get(b"mpv_render_context_free")?,
                _library: l,
            };
            let mpv = create();
            if mpv.is_null() {
                bail!("Could not start the player");
            }
            let watched = RefCell::new(WATCHED.iter().map(|n| (n.to_string(), None)).collect());
            let player = Self { api, mpv, render: ptr::null_mut(), repaint: None, watched, seeking: Cell::new(None), wanted: Cell::new(None) };
            for (name, value) in options {
                let (n, v) = (CString::new(*name)?, CString::new(*value)?);
                player.check((player.api.set_option)(mpv, n.as_ptr(), v.as_ptr())).context(name.to_string())?;
            }
            player.check(initialize(mpv))?;
            for name in WATCHED {
                let n = CString::new(name)?;
                player.check((player.api.observe)(mpv, 0, n.as_ptr(), STRING))?;
            }
            Ok(player)
        }
    }

    /// Draws into OpenGL from now on. The context must be current here, in `draw` and on drop.
    pub fn attach(&mut self, loader: &GlLoader, repaint: Repaint) -> Result<()> {
        let mut init = GlInit { load: load_gl, context: loader as *const _ as *mut _ };
        let mut params = [
            Param { kind: API_TYPE, data: c"opengl".as_ptr() as *mut _ },
            Param { kind: OPENGL_INIT, data: &mut init as *mut _ as *mut _ },
            Param { kind: 0, data: ptr::null_mut() },
        ];
        let code = unsafe { (self.api.render_create)(&mut self.render, self.mpv, params.as_mut_ptr()) };
        self.check(code).context("video output")?;
        let repaint = &**self.repaint.insert(Box::new(repaint)) as *const Repaint as *mut c_void;
        unsafe {
            (self.api.render_on_update)(self.render, wake, repaint);
            (self.api.on_event)(self.mpv, Some(wake), repaint);
        }
        Ok(())
    }

    /// Whether there is a new picture to draw.
    pub fn has_frame(&self) -> bool {
        unsafe { (self.api.render_update)(self.render) & HAS_FRAME != 0 }
    }

    /// Takes in what mpv reported. Call it before using anything else in a frame.
    pub fn update(&self) {
        loop {
            let event = unsafe { &*(self.api.next_event)(self.mpv, 0.0) };
            match event.kind {
                NO_EVENT => break,
                PLAYBACK_RESTART => self.seeking.set(None),
                COMMAND_REPLY if event.error < 0 => self.seeking.set(None),
                PROPERTY_CHANGE => unsafe {
                    let p = &*(event.data as *const Property);
                    let text = |s: *const c_char| CStr::from_ptr(s).to_string_lossy().into_owned();
                    let value = (p.format == STRING).then(|| text(*(p.data as *const *const c_char)));
                    self.watched.borrow_mut().insert(text(p.name), value);
                },
                _ => {}
            }
        }
        if self.seeking.get().is_none()
            && let Some((to, exact)) = self.wanted.take()
        {
            self.seek(to, exact);
        }
    }

    /// Goes to a time in seconds, or as soon as the running seek is done.
    pub fn seek(&self, to: f64, exact: bool) {
        if self.seeking.get().is_some() {
            self.wanted.set(Some((to, exact)));
        } else if self.post(&["seek", &format!("{to:.6}"), if exact { "absolute+exact" } else { "absolute+keyframes" }]).is_ok() {
            self.seeking.set(Some(to));
        }
    }

    pub fn is_seeking(&self) -> bool {
        self.seeking.get().is_some()
    }

    /// Where playback is, or is about to be.
    pub fn position(&self) -> f64 {
        self.wanted.get().map(|w| w.0).or(self.seeking.get()).or_else(|| self.number("time-pos")).unwrap_or(0.0)
    }

    /// Opens a file and forgets seeks meant for the last one.
    pub fn load(&self, path: &Path) -> Result<()> {
        self.seeking.set(None);
        self.wanted.set(None);
        for name in WATCHED.iter().filter(|n| !matches!(**n, "pause" | "speed")) {
            self.watched.borrow_mut().insert(name.to_string(), None);
        }
        self.command(&["loadfile", &path.to_string_lossy()])
    }

    pub fn draw(&self, framebuffer: u32, width: i32, height: i32) {
        let mut fbo = Fbo { id: framebuffer as c_int, width, height, format: 0 };
        let mut wait: c_int = 0;
        let mut params = [
            Param { kind: OPENGL_FBO, data: &mut fbo as *mut _ as *mut _ },
            Param { kind: BLOCK_FOR_TARGET_TIME, data: &mut wait as *mut _ as *mut _ },
            Param { kind: 0, data: ptr::null_mut() },
        ];
        unsafe { (self.api.render_draw)(self.render, params.as_mut_ptr()) };
    }

    fn check(&self, code: c_int) -> Result<()> {
        if code < 0 {
            bail!("{}", unsafe { CStr::from_ptr((self.api.error)(code)) }.to_string_lossy());
        }
        Ok(())
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        with_list(args, |list| self.check(unsafe { (self.api.command)(self.mpv, list) }))
    }

    /// Like `command`, without waiting for it.
    pub fn post(&self, args: &[&str]) -> Result<()> {
        with_list(args, |list| self.check(unsafe { (self.api.command_async)(self.mpv, 0, list) }))
    }

    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        self.check(unsafe { (self.api.set_property)(self.mpv, n.as_ptr(), v.as_ptr()) }).with_context(|| format!("{name}={value}"))
    }

    pub fn get(&self, name: &str) -> Option<String> {
        if let Some(value) = self.watched.borrow().get(name) {
            return value.clone();
        }
        let n = CString::new(name).ok()?;
        unsafe {
            let text = (self.api.get_property)(self.mpv, n.as_ptr());
            if text.is_null() {
                return None;
            }
            let copy = CStr::from_ptr(text).to_string_lossy().into_owned();
            (self.api.free)(text as *mut _);
            Some(copy)
        }
    }

    pub fn number(&self, name: &str) -> Option<f64> {
        self.get(name)?.parse().ok()
    }
}

fn with_list(args: &[&str], run: impl FnOnce(*const *const c_char) -> Result<()>) -> Result<()> {
    let args = args.iter().map(|a| CString::new(*a)).collect::<Result<Vec<_>, _>>()?;
    let mut list: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
    list.push(ptr::null());
    run(list.as_ptr())
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            (self.api.on_event)(self.mpv, None, ptr::null_mut());
            if !self.render.is_null() {
                (self.api.render_free)(self.render);
            }
            (self.api.destroy)(self.mpv)
        }
    }
}
