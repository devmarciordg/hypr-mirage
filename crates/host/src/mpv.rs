//! Minimal libmpv client: `dlopen`, one player per monitor, properties and `loadfile`.
//! The render API (OpenGL) lives in `mpv_render.rs` and borrows the raw handle from here.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::Library;

const CANDIDATES: &[&str] = &["libmpv.so.2", "libmpv.so"];

/// Opaque `mpv_handle`.
#[repr(C)]
pub struct RawHandle {
    _private: [u8; 0],
}

type FnCreate = unsafe extern "C" fn() -> *mut RawHandle;
type FnInit = unsafe extern "C" fn(*mut RawHandle) -> c_int;
type FnSetStr = unsafe extern "C" fn(*mut RawHandle, *const c_char, *const c_char) -> c_int;
type FnGetStr = unsafe extern "C" fn(*mut RawHandle, *const c_char) -> *mut c_char;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnCommand = unsafe extern "C" fn(*mut RawHandle, *mut *const c_char) -> c_int;
type FnDestroy = unsafe extern "C" fn(*mut RawHandle);
type FnErr = unsafe extern "C" fn(c_int) -> *const c_char;

/// How the video fills the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleMode {
    Fill,
    Fit,
    Stretch,
    Center,
}

impl ScaleMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "fill" => Some(Self::Fill),
            "fit" => Some(Self::Fit),
            "stretch" => Some(Self::Stretch),
            "center" => Some(Self::Center),
            _ => None,
        }
    }

    /// mpv properties that produce the mode, as `(name, value)` pairs.
    fn options(self) -> [(&'static str, &'static str); 3] {
        match self {
            Self::Fill => [
                ("keepaspect", "yes"),
                ("panscan", "1.0"),
                ("video-unscaled", "no"),
            ],
            Self::Fit => [
                ("keepaspect", "yes"),
                ("panscan", "0.0"),
                ("video-unscaled", "no"),
            ],
            Self::Stretch => [
                ("keepaspect", "no"),
                ("panscan", "0.0"),
                ("video-unscaled", "no"),
            ],
            Self::Center => [
                ("keepaspect", "yes"),
                ("panscan", "0.0"),
                ("video-unscaled", "yes"),
            ],
        }
    }
}

pub struct PlayerConfig {
    pub scale: ScaleMode,
    /// 0 mutes and skips audio decoding.
    pub volume: u8,
    pub speed: f64,
    pub perf: Perf,
}

/// The loaded library and the symbols every player needs.
pub struct MpvLib {
    _lib: Library,
    path: PathBuf,
    create: FnCreate,
    init: FnInit,
    set_option: FnSetStr,
    set_property: FnSetStr,
    get_property: FnGetStr,
    free: FnFree,
    command: FnCommand,
    destroy: FnDestroy,
    error_string: FnErr,
}

impl MpvLib {
    pub fn load(explicit: Option<&Path>) -> Result<Arc<Self>, String> {
        let mut tried = Vec::new();
        let list: Vec<PathBuf> = explicit.map_or_else(
            || CANDIDATES.iter().map(PathBuf::from).collect(),
            |p| vec![p.to_path_buf()],
        );
        for path in list {
            // SAFETY: opening a shared library runs its initialisers; libmpv's are benign and this
            // is the library the user asked for (or the system's `libmpv`).
            match unsafe { Library::new(&path) } {
                Ok(lib) => return Self::bind(lib, path),
                Err(e) => tried.push(format!("{}: {e}", path.display())),
            }
        }
        Err(format!("libmpv not found ({})", tried.join("; ")))
    }

    fn bind(lib: Library, path: PathBuf) -> Result<Arc<Self>, String> {
        macro_rules! sym {
            ($name:literal) => {
                // SAFETY: the function types above match the libmpv client API (`mpv/client.h`,
                // ABI 2); the symbol is copied out and `_lib` keeps the library mapped.
                *unsafe { lib.get(concat!($name, "\0").as_bytes()) }
                    .map_err(|e| format!("{}: {e}", $name))?
            };
        }
        Ok(Arc::new(Self {
            create: sym!("mpv_create"),
            init: sym!("mpv_initialize"),
            set_option: sym!("mpv_set_option_string"),
            set_property: sym!("mpv_set_property_string"),
            get_property: sym!("mpv_get_property_string"),
            free: sym!("mpv_free"),
            command: sym!("mpv_command"),
            destroy: sym!("mpv_terminate_destroy"),
            error_string: sym!("mpv_error_string"),
            path,
            _lib: lib,
        }))
    }

    /// The path that opened, for the render API to open again (same mapping).
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn check(&self, code: c_int, what: &str) -> Result<(), String> {
        if code >= 0 {
            return Ok(());
        }
        // SAFETY: `mpv_error_string` returns a static NUL-terminated string for any code.
        let msg = unsafe { CStr::from_ptr((self.error_string)(code)) };
        Err(format!("{what}: {}", msg.to_string_lossy()))
    }
}

fn cstr(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("NUL byte in {s:?}"))
}

/// How much work the worker may spend per frame. Chosen by the user (or by the hardware, in the manager).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Perf {
    /// Cheapest: fast scalers, one decoder thread, at most 30 presented frames per second.
    Low,
    #[default]
    Balanced,
    /// mpv's own quality defaults and automatic decoder threads.
    High,
}

impl Perf {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "low" => Some(Self::Low),
            "balanced" => Some(Self::Balanced),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    fn decoder_threads(self) -> &'static str {
        match self {
            Self::Low => "1",
            Self::Balanced => "2",
            Self::High => "0",
        }
    }

    /// Presented-frames-per-second ceiling this profile implies, if any.
    pub fn fps_cap(self) -> Option<u32> {
        (self == Self::Low).then_some(30)
    }
}

/// One mpv instance; destroyed on drop.
pub struct Player {
    lib: Arc<MpvLib>,
    raw: *mut RawHandle,
}

/// Numbers worth logging.
pub struct Stats {
    pub hwdec: Option<String>,
    pub fps: Option<f64>,
    pub dropped: Option<i64>,
}

impl Player {
    /// A player that draws through the render API (`vo=libmpv`), looping, with no UI of its own.
    pub fn new(lib: &Arc<MpvLib>, cfg: &PlayerConfig) -> Result<Self, String> {
        // SAFETY: `mpv_create` has no preconditions; a null result is handled below.
        let raw = unsafe { (lib.create)() };
        if raw.is_null() {
            return Err("mpv_create failed".into());
        }
        let p = Self {
            lib: Arc::clone(lib),
            raw,
        };
        // First, so the individual options below win over the profile's bundle. Older mpv has no `fast`.
        if cfg.perf != Perf::High
            && let Err(err) = p.option("profile", "fast")
        {
            tracing::warn!(%err, "mpv profile fast unavailable");
        }
        let muted = cfg.volume == 0;
        let volume = cfg.volume.to_string();
        let speed = format!("{}", cfg.speed);
        for (k, v) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("terminal", "no"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("vo", "libmpv"),
            ("hwdec", "auto-safe"),
            ("loop-file", "inf"),
            ("keep-open", "yes"),
            ("image-display-duration", "inf"),
            ("ytdl", "no"),
            ("audio-display", "no"),
            ("cache", "no"),
            ("demuxer-max-bytes", "32MiB"),
            ("demuxer-readahead-secs", "2"),
            ("volume", &volume),
            ("speed", &speed),
            ("vd-lavc-threads", cfg.perf.decoder_threads()),
        ] {
            p.option(k, v)?;
        }
        if muted {
            p.option("aid", "no")?;
        }
        for (k, v) in cfg.scale.options() {
            p.option(k, v)?;
        }
        let cptr = p.raw;
        // SAFETY: `raw` is a live, not yet initialised handle owned by `p`.
        let code = unsafe { (lib.init)(cptr) };
        lib.check(code, "mpv_initialize")?;
        Ok(p)
    }

    fn option(&self, name: &str, value: &str) -> Result<(), String> {
        let (n, v) = (cstr(name)?, cstr(value)?);
        // SAFETY: `raw` is live; both strings are NUL-terminated and outlive the call.
        let code = unsafe { (self.lib.set_option)(self.raw, n.as_ptr(), v.as_ptr()) };
        self.lib.check(code, &format!("option {name}"))
    }

    pub fn raw(&self) -> *mut RawHandle {
        self.raw
    }

    pub fn set_property(&self, name: &str, value: &str) -> Result<(), String> {
        let (n, v) = (cstr(name)?, cstr(value)?);
        // SAFETY: as in `option`.
        let code = unsafe { (self.lib.set_property)(self.raw, n.as_ptr(), v.as_ptr()) };
        self.lib.check(code, &format!("property {name}"))
    }

    pub fn property(&self, name: &str) -> Option<String> {
        let n = cstr(name).ok()?;
        // SAFETY: `raw` is live; the returned string is copied and then released with `mpv_free`.
        unsafe {
            let p = (self.lib.get_property)(self.raw, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.lib.free)(p.cast());
            Some(s)
        }
    }

    pub fn load_file(&self, path: &Path) -> Result<(), String> {
        let file = cstr(&path.display().to_string())?;
        let cmd = cstr("loadfile")?;
        let mode = cstr("replace")?;
        let mut argv = [cmd.as_ptr(), file.as_ptr(), mode.as_ptr(), std::ptr::null()];
        // SAFETY: `argv` is a NULL-terminated array of NUL-terminated strings kept alive here.
        let code = unsafe { (self.lib.command)(self.raw, argv.as_mut_ptr()) };
        self.lib.check(code, "loadfile")
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.set_property("pause", if paused { "yes" } else { "no" })
    }

    pub fn stats(&self) -> Stats {
        Stats {
            hwdec: self.property("hwdec-current"),
            fps: self
                .property("estimated-vf-fps")
                .and_then(|s| s.parse().ok()),
            dropped: self
                .property("vo-drop-frame-count")
                .and_then(|s| s.parse().ok()),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: the handle is destroyed exactly once, after its render context (field order in
        // `Monitor` guarantees the context is freed first).
        unsafe { (self.lib.destroy)(self.raw) };
    }
}
