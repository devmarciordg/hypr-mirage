//! libmpv render API (OpenGL): FFI + RAII for `mpv_render_context`.

use std::ffi::{c_char, c_int, c_void};
use std::path::Path;
use std::sync::Arc;

use crate::mpv::RawHandle;
use libloading::Library;

const API_TYPE: c_int = 1;
const OPENGL_INIT_PARAMS: c_int = 2;
const OPENGL_FBO: c_int = 3;
const FLIP_Y: c_int = 4;
const WL_DISPLAY: c_int = 9;
pub const UPDATE_FRAME: u64 = 1;

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}
type GetProcAddress = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
#[repr(C)]
struct OpenGlInitParams {
    get_proc_address: GetProcAddress,
    ctx: *mut c_void,
}
#[repr(C)]
struct OpenGlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

type FnCreate = unsafe extern "C" fn(*mut *mut c_void, *mut RawHandle, *mut RenderParam) -> c_int;
type FnSetCb =
    unsafe extern "C" fn(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void);
type FnUpdate = unsafe extern "C" fn(*mut c_void) -> u64;
type FnRender = unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int;
type FnSwap = unsafe extern "C" fn(*mut c_void);
type FnFree = unsafe extern "C" fn(*mut c_void);

/// Render API symbols. Re-opening the already-loaded libmpv returns the same library.
pub struct RenderApi {
    _lib: Library,
    create: FnCreate,
    set_cb: FnSetCb,
    update: FnUpdate,
    render: FnRender,
    swap: FnSwap,
    free: FnFree,
}

impl RenderApi {
    pub fn load(path: &Path) -> Result<Arc<Self>, String> {
        // SAFETY: loading the same libmpv that `MpvLib` already validated; symbol types
        // below match `mpv/render.h` (libmpv ABI 2).
        unsafe {
            let lib = Library::new(path).map_err(|e| format!("dlopen {}: {e}", path.display()))?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("{}: {e}", $name))?
                };
            }
            Ok(Arc::new(Self {
                create: sym!("mpv_render_context_create"),
                set_cb: sym!("mpv_render_context_set_update_callback"),
                update: sym!("mpv_render_context_update"),
                render: sym!("mpv_render_context_render"),
                swap: sym!("mpv_render_context_report_swap"),
                free: sym!("mpv_render_context_free"),
                _lib: lib,
            }))
        }
    }
}

pub type WakeFn = Box<dyn Fn() + Send + Sync>;

/// RAII `mpv_render_context*`. Must be dropped (with the GL context current) before the
/// `Player` that owns the `mpv_handle`.
pub struct RenderContext {
    raw: *mut c_void,
    api: Arc<RenderApi>,
    _wake: Box<WakeFn>,
}

unsafe extern "C" fn on_update(ctx: *mut c_void) {
    // SAFETY: `ctx` is the `Box<WakeFn>` kept alive by `RenderContext::_wake`; the callback is
    // cleared before that box is dropped. Runs on an mpv thread: it may only wake the loop.
    let wake = unsafe { &*ctx.cast::<WakeFn>() };
    wake();
}

impl RenderContext {
    /// EGL must be current. `wl_display` enables VA-API interop.
    pub fn new(
        api: &Arc<RenderApi>,
        mpv: *mut RawHandle,
        gpa: GetProcAddress,
        gpa_ctx: *mut c_void,
        wl_display: *mut c_void,
        wake: WakeFn,
    ) -> Result<Self, String> {
        let mut init = OpenGlInitParams {
            get_proc_address: gpa,
            ctx: gpa_ctx,
        };
        let mut params = [
            RenderParam {
                kind: API_TYPE,
                data: c"opengl".as_ptr().cast_mut().cast(),
            },
            RenderParam {
                kind: OPENGL_INIT_PARAMS,
                data: std::ptr::from_mut(&mut init).cast(),
            },
            RenderParam {
                kind: WL_DISPLAY,
                data: wl_display,
            },
            RenderParam {
                kind: 0,
                data: std::ptr::null_mut(),
            },
        ];
        let mut raw = std::ptr::null_mut();
        // SAFETY: `params` is INVALID-terminated and its pointees outlive the call; `mpv` is a
        // live, initialized handle with `vo=libmpv`.
        let code = unsafe { (api.create)(&mut raw, mpv, params.as_mut_ptr()) };
        if code < 0 || raw.is_null() {
            return Err(format!("mpv_render_context_create failed: {code}"));
        }
        let wake = Box::new(wake);
        // SAFETY: `raw` is the context just created; `wake` is heap-allocated and stays alive
        // until `Drop` clears the callback.
        unsafe {
            (api.set_cb)(
                raw,
                Some(on_update),
                std::ptr::from_ref::<WakeFn>(&wake).cast_mut().cast(),
            )
        };
        Ok(Self {
            raw,
            api: Arc::clone(api),
            _wake: wake,
        })
    }

    /// Flags describing what changed (`UPDATE_FRAME` = a new frame is ready).
    pub fn update(&self) -> u64 {
        // SAFETY: `self.raw` is a live render context.
        unsafe { (self.api.update)(self.raw) }
    }

    /// Renders into the current default framebuffer (fbo 0, y-flipped).
    pub fn render(&self, w: i32, h: i32) -> Result<(), String> {
        let mut fbo = OpenGlFbo {
            fbo: 0,
            w,
            h,
            internal_format: 0,
        };
        let mut flip: c_int = 1;
        let mut params = [
            RenderParam {
                kind: OPENGL_FBO,
                data: std::ptr::from_mut(&mut fbo).cast(),
            },
            RenderParam {
                kind: FLIP_Y,
                data: std::ptr::from_mut(&mut flip).cast(),
            },
            RenderParam {
                kind: 0,
                data: std::ptr::null_mut(),
            },
        ];
        // SAFETY: live context, INVALID-terminated params whose pointees outlive the call, GL current.
        let code = unsafe { (self.api.render)(self.raw, params.as_mut_ptr()) };
        if code < 0 {
            Err(format!("mpv_render_context_render failed: {code}"))
        } else {
            Ok(())
        }
    }

    pub fn report_swap(&self) {
        // SAFETY: `self.raw` is a live render context.
        unsafe { (self.api.swap)(self.raw) }
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        // SAFETY: clear the callback first so no mpv thread touches `_wake`, then free once.
        unsafe {
            (self.api.set_cb)(self.raw, None, std::ptr::null_mut());
            (self.api.free)(self.raw);
        }
    }
}
