//! Wayland event loop: one wlr-layer-shell background surface + mpv render context per monitor.

use std::ffi::c_void;
use std::sync::Arc;

use crate::mpv::{MpvLib, Player, PlayerConfig};
use khronos_egl as kegl;
use smithay_client_toolkit::compositor::{
    CompositorHandler, CompositorState, FrameCallbackData, Region,
};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, channel, ping};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{wl_output, wl_surface};
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};

use crate::cli::Args;
use crate::egl::{self, Egl};
use crate::hyprland::{self, FullscreenMap};
use crate::mpv_render::{RenderApi, RenderContext, UPDATE_FRAME};

/// Field order is drop order: render context before the mpv handle, layer last.
struct Monitor {
    render: Option<RenderContext>,
    player: Player,
    egl_surface: Option<kegl::Surface>,
    wl_egl: Option<wayland_egl::WlEglSurface>,
    layer: LayerSurface,
    output: wl_output::WlOutput,
    name: String,
    /// Index into `Args::jobs`.
    job: usize,
    plays_audio: bool,
    last_draw: Option<std::time::Instant>,
    size_px: (i32, i32),
    scale: i32,
    /// Waiting for the compositor's frame callback.
    frame_pending: bool,
    /// mpv produced a frame while `frame_pending`.
    dirty: bool,
    paused_by_fullscreen: bool,
    /// Frames presented since the last stats line (diagnostics only).
    draws: u32,
}

struct App {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    qh: QueueHandle<App>,
    egl: Egl,
    wl_display: *mut c_void,
    mpv_lib: Arc<MpvLib>,
    render_api: Arc<RenderApi>,
    args: Args,
    min_interval: Option<std::time::Duration>,
    monitors: Vec<Monitor>,
    wake: ping::Ping,
    exit: bool,
    failure: Option<String>,
}

pub fn run(args: Args) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
    let (globals, queue) =
        registry_queue_init::<App>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();

    let mpv_lib = MpvLib::load(args.mpv_lib.as_deref()).map_err(|e| format!("libmpv: {e}"))?;
    let render_api = RenderApi::load(mpv_lib.path())?;
    let (wake, wake_source) = ping::make_ping().map_err(|e| format!("ping: {e}"))?;

    let mut app = App {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)
            .map_err(|e| format!("wl_compositor: {e}"))?,
        layer_shell: LayerShell::bind(&globals, &qh)
            .map_err(|e| format!("wlr-layer-shell: {e}"))?,
        qh: qh.clone(),
        egl: Egl::new(&conn)?,
        wl_display: conn.backend().display_ptr().cast(),
        mpv_lib,
        render_api,
        monitors: Vec::new(),
        wake,
        exit: false,
        failure: None,
        min_interval: args.min_frame_interval(),
        args,
    };

    let mut event_loop: EventLoop<App> =
        EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let handle = event_loop.handle();
    WaylandSource::new(conn, queue)
        .insert(handle.clone())
        .map_err(|e| format!("wayland source: {e}"))?;
    handle
        .insert_source(wake_source, |(), (), app: &mut App| {
            for idx in 0..app.monitors.len() {
                let flags = app.monitors[idx]
                    .render
                    .as_ref()
                    .map_or(0, RenderContext::update);
                if flags & UPDATE_FRAME != 0 {
                    app.draw(idx);
                }
            }
        })
        .map_err(|e| format!("ping source: {e}"))?;

    // Diagnostics: `RUST_LOG=hypr_mirage=debug` prints draws/s and mpv stats every 10 s.
    handle
        .insert_source(
            Timer::from_duration(std::time::Duration::from_secs(10)),
            |_, (), app: &mut App| {
                for m in &mut app.monitors {
                    let st = m.player.stats();
                    tracing::debug!(
                        monitor = %m.name,
                        draws_per_s = f64::from(m.draws) / 10.0,
                        hwdec = ?st.hwdec,
                        fps = ?st.fps,
                        dropped = ?st.dropped,
                        "stats"
                    );
                    m.draws = 0;
                }
                TimeoutAction::ToDuration(std::time::Duration::from_secs(10))
            },
        )
        .map_err(|e| format!("stats timer: {e}"))?;

    if app.args.pause_on_fullscreen {
        match hyprland::socket_dir() {
            Some(dir) => {
                let (tx, rx) = channel::channel::<FullscreenMap>();
                handle
                    .insert_source(rx, |event, (), app: &mut App| {
                        if let channel::Event::Msg(map) = event {
                            app.apply_fullscreen(&map);
                        }
                    })
                    .map_err(|e| format!("hyprland channel: {e}"))?;
                hyprland::spawn_watcher(dir, tx);
            }
            None => tracing::warn!("not under Hyprland: pause-on-fullscreen disabled"),
        }
    }

    while !app.exit {
        event_loop
            .dispatch(None, &mut app)
            .map_err(|e| format!("dispatch: {e}"))?;
    }
    for m in std::mem::take(&mut app.monitors) {
        app.egl_teardown(m);
    }
    app.failure.map_or(Ok(()), Err)
}

impl App {
    fn add_monitor(&mut self, output: wl_output::WlOutput) {
        let Some(info) = self.outputs.info(&output) else {
            return;
        };
        let name = info
            .name
            .clone()
            .unwrap_or_else(|| format!("output-{}", output.id()));
        let Some(job_idx) = self.args.job_for(&name) else {
            return;
        };
        if self.monitors.iter().any(|m| m.output == output) {
            return;
        }
        let job = &self.args.jobs[job_idx];

        let cfg = PlayerConfig {
            scale: job.scale,
            volume: job.volume,
            speed: job.speed,
            perf: self.args.perf,
        };
        let player = match Player::new(&self.mpv_lib, &cfg) {
            Ok(p) => p,
            Err(err) => return self.fail(format!("mpv init ({name}): {err}")),
        };
        if let Some(hwdec) = &self.args.hwdec
            && let Err(err) = player.set_property("hwdec", hwdec)
        {
            tracing::warn!(%err, "could not set hwdec");
        }

        // Only the first audible monitor plays sound: a second mpv would only play it out of sync.
        let plays_audio = job.volume > 0 && !self.monitors.iter().any(|m| m.plays_audio);
        if !plays_audio && let Err(err) = player.set_property("aid", "no") {
            tracing::warn!(%err, "could not disable audio");
        }

        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Background,
            Some("hypr-mirage-wallpaper"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        match Region::new(&self.compositor) {
            // Empty input region: clicks fall through to whatever is below.
            Ok(region) => layer
                .wl_surface()
                .set_input_region(Some(region.wl_region())),
            Err(err) => tracing::warn!(%err, "could not create empty input region"),
        }
        layer.commit();

        tracing::info!(monitor = %name, "wallpaper surface created");
        self.monitors.push(Monitor {
            render: None,
            player,
            egl_surface: None,
            wl_egl: None,
            layer,
            output,
            name,
            job: job_idx,
            plays_audio,
            last_draw: None,
            size_px: (0, 0),
            // shortcut: integer scale only, no wp_fractional_scale; add it for fractional-scale setups.
            scale: info.scale_factor.max(1),
            frame_pending: false,
            dirty: false,
            paused_by_fullscreen: false,
            draws: 0,
        });
    }

    fn fail(&mut self, msg: String) {
        tracing::error!("{msg}");
        self.failure.get_or_insert(msg);
        self.exit = true;
    }

    fn find_layer(&self, layer: &LayerSurface) -> Option<usize> {
        self.monitors.iter().position(|m| &m.layer == layer)
    }

    fn on_configure(&mut self, idx: usize, new_size: (u32, u32)) {
        let m = &mut self.monitors[idx];
        let (Ok(w), Ok(h)) = (i32::try_from(new_size.0), i32::try_from(new_size.1)) else {
            return;
        };
        if w == 0 || h == 0 {
            return;
        }
        m.size_px = (w * m.scale, h * m.scale);
        m.layer.wl_surface().set_buffer_scale(m.scale);
        if let Some(wl_egl) = &m.wl_egl {
            wl_egl.resize(m.size_px.0, m.size_px.1, 0, 0);
            self.draw(idx);
            return;
        }

        let wl_egl = match wayland_egl::WlEglSurface::new(
            m.layer.wl_surface().id(),
            m.size_px.0,
            m.size_px.1,
        ) {
            Ok(s) => s,
            Err(err) => return self.fail(format!("wl_egl_window: {err}")),
        };
        let surface = match self.egl.create_surface(&wl_egl) {
            Ok(s) => s,
            Err(err) => return self.fail(err),
        };
        if let Err(err) = self.egl.make_current(surface) {
            return self.fail(err);
        }
        let wake = self.wake.clone();
        let render = RenderContext::new(
            &self.render_api,
            m.player.raw(),
            egl::get_proc_address,
            std::ptr::from_ref(&self.egl).cast_mut().cast(),
            self.wl_display,
            Box::new(move || wake.ping()),
        );
        let render = match render {
            Ok(r) => r,
            Err(err) => return self.fail(err),
        };
        m.wl_egl = Some(wl_egl);
        m.egl_surface = Some(surface);
        m.render = Some(render);
        if let Err(err) = m.player.load_file(&self.args.jobs[m.job].file) {
            return self.fail(format!("loadfile: {err}"));
        }
        // First (black) frame so the compositor maps the surface.
        self.draw(idx);
    }

    fn draw(&mut self, idx: usize) {
        let m = &mut self.monitors[idx];
        if m.frame_pending {
            m.dirty = true;
            return;
        }
        // Frame-rate ceiling of the performance profile: skip this frame; mpv announces the next one.
        if let (Some(min), Some(last)) = (self.min_interval, m.last_draw)
            && last.elapsed() < min
        {
            return;
        }
        let (Some(render), Some(surface)) = (&m.render, m.egl_surface) else {
            return;
        };
        let result = self
            .egl
            .make_current(surface)
            .and_then(|()| render.render(m.size_px.0, m.size_px.1));
        if let Err(err) = result {
            return self.fail(err);
        }
        let wl = m.layer.wl_surface();
        wl.frame(&self.qh, FrameCallbackData(wl.clone()));
        if let Err(err) = self.egl.swap(surface) {
            return self.fail(err);
        }
        render.report_swap();
        m.frame_pending = true;
        m.dirty = false;
        m.draws += 1;
        m.last_draw = Some(std::time::Instant::now());
    }

    fn apply_fullscreen(&mut self, map: &FullscreenMap) {
        for m in &mut self.monitors {
            let fs = map.get(&m.name).copied().unwrap_or(false);
            if fs == m.paused_by_fullscreen {
                continue;
            }
            match m.player.set_paused(fs) {
                Ok(()) => {
                    m.paused_by_fullscreen = fs;
                    tracing::info!(monitor = %m.name, "{}", if fs { "paused" } else { "resumed" });
                }
                Err(err) => tracing::warn!(monitor = %m.name, %err, "pause toggle failed"),
            }
        }
    }

    /// Frees GL objects in the order libmpv requires (render context, then mpv handle).
    fn egl_teardown(&self, m: Monitor) {
        let Monitor {
            render,
            player,
            egl_surface,
            wl_egl,
            layer,
            ..
        } = m;
        if let Some(s) = egl_surface {
            let _ = self.egl.make_current(s);
        }
        drop(render);
        drop(player);
        if let Some(s) = egl_surface {
            self.egl.destroy_surface(s);
        }
        drop(wl_egl);
        drop(layer);
    }

    fn remove_where(&mut self, pred: impl Fn(&Monitor) -> bool) {
        if let Some(i) = self.monitors.iter().position(pred) {
            let m = self.monitors.remove(i);
            tracing::info!(monitor = %m.name, "wallpaper surface removed");
            self.egl_teardown(m);
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        let Some(idx) = self
            .monitors
            .iter()
            .position(|m| m.layer.wl_surface() == surface)
        else {
            return;
        };
        self.monitors[idx].frame_pending = false;
        if self.monitors[idx].dirty {
            self.draw(idx);
        }
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.add_monitor(output);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.remove_where(|m| m.output == output);
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.remove_where(|m| &m.layer == layer);
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(idx) = self.find_layer(layer) {
            self.on_configure(idx, configure.new_size);
        }
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_dispatch2!(App);
delegate_registry!(App);
