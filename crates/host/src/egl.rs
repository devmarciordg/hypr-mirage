//! One EGL display + GLES3 context shared by every monitor's window surface.

use std::ffi::{c_char, c_void};

use khronos_egl as egl;
use smithay_client_toolkit::reexports::client::Connection;

/// `EGL_PLATFORM_WAYLAND_KHR`.
const PLATFORM_WAYLAND: egl::Enum = 0x31D8;

pub struct Egl {
    pub inst: egl::Instance<egl::Static>,
    pub display: egl::Display,
    pub config: egl::Config,
    pub context: egl::Context,
}

impl Egl {
    pub fn new(conn: &Connection) -> Result<Self, String> {
        let inst = egl::Instance::new(egl::Static);
        let wl_display = conn.backend().display_ptr().cast::<c_void>();
        // SAFETY: `wl_display` is the live `wl_display*` owned by `conn`, which outlives this
        // `Egl` (both are held by `App`), and PLATFORM_WAYLAND expects exactly that pointer.
        let display =
            unsafe { inst.get_platform_display(PLATFORM_WAYLAND, wl_display, &[egl::ATTRIB_NONE]) }
                .map_err(|e| format!("eglGetPlatformDisplay: {e}"))?;
        inst.initialize(display)
            .map_err(|e| format!("eglInitialize: {e}"))?;
        inst.bind_api(egl::OPENGL_ES_API)
            .map_err(|e| format!("eglBindAPI: {e}"))?;

        let config = inst
            .choose_first_config(
                display,
                &[
                    egl::SURFACE_TYPE,
                    egl::WINDOW_BIT,
                    egl::RENDERABLE_TYPE,
                    egl::OPENGL_ES3_BIT,
                    egl::RED_SIZE,
                    8,
                    egl::GREEN_SIZE,
                    8,
                    egl::BLUE_SIZE,
                    8,
                    egl::NONE,
                ],
            )
            .map_err(|e| format!("eglChooseConfig: {e}"))?
            .ok_or("no EGL config with RGB8 + GLES3 + window surface")?;
        let context = inst
            .create_context(
                display,
                config,
                None,
                &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
            )
            .map_err(|e| format!("eglCreateContext: {e}"))?;
        Ok(Self {
            inst,
            display,
            config,
            context,
        })
    }

    pub fn create_surface(
        &self,
        wl_egl: &wayland_egl::WlEglSurface,
    ) -> Result<egl::Surface, String> {
        // SAFETY: `wl_egl.ptr()` is a live `wl_egl_window*`, the native window type of the
        // Wayland platform display; the caller keeps `wl_egl` alive until the surface is destroyed.
        unsafe {
            self.inst.create_window_surface(
                self.display,
                self.config,
                wl_egl.ptr() as *mut c_void,
                None,
            )
        }
        .map_err(|e| format!("eglCreateWindowSurface: {e}"))
    }

    /// Interval 0 is required: with 1, swapping a hidden surface (fullscreen window on top)
    /// can block the whole loop, and mpv already paces on the compositor frame callback.
    pub fn make_current(&self, s: egl::Surface) -> Result<(), String> {
        self.inst
            .make_current(self.display, Some(s), Some(s), Some(self.context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))?;
        self.inst
            .swap_interval(self.display, 0)
            .map_err(|e| format!("eglSwapInterval: {e}"))
    }

    pub fn swap(&self, s: egl::Surface) -> Result<(), String> {
        self.inst
            .swap_buffers(self.display, s)
            .map_err(|e| format!("eglSwapBuffers: {e}"))
    }

    pub fn destroy_surface(&self, s: egl::Surface) {
        if let Err(err) = self.inst.destroy_surface(self.display, s) {
            tracing::warn!(%err, "eglDestroySurface failed");
        }
    }
}

/// `get_proc_address` for mpv. `ctx` must be a `*const Egl`.
///
/// # Safety
/// `ctx` points to a live `Egl` and `name` to a NUL-terminated string (mpv guarantees the latter).
pub unsafe extern "C" fn get_proc_address(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: upheld by the caller contract above.
    let (egl, name) = unsafe { (&*ctx.cast::<Egl>(), std::ffi::CStr::from_ptr(name)) };
    name.to_str()
        .ok()
        .and_then(|n| egl.inst.get_proc_address(n))
        .map_or(std::ptr::null_mut(), |f| f as *mut c_void)
}
