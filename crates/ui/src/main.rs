//! Manager UI for hypr-mirage: a WebKitGTK window with its own HTML front-end (`../web`),
//! driving `hypr-mirage` workers.

#[cfg(target_os = "linux")]
mod backend;
mod creator;
#[cfg(target_os = "linux")]
mod thumbs;

#[cfg(target_os = "linux")]
use tao::{
    dpi::LogicalSize,
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::unix::WindowExtUnix,
    window::WindowBuilder,
};
#[cfg(target_os = "linux")]
use wry::{WebView, WebViewBuilder, WebViewBuilderExtUnix};

#[cfg(target_os = "linux")]
enum UserEvent {
    Ipc(String),
    Picked(backend::Picked),
    /// Progress and results from the wallpaper creator's threads.
    Create(serde_json::Value),
    /// Test hook: `MIRAGE_UI_EVAL=<js>` runs once, 3 s after start.
    Eval(String),
}

/// The page reads its language from here (no flash of the wrong one).
#[cfg(target_os = "linux")]
fn init_script(lang: &str) -> String {
    format!("window.__LANG__ = \"{lang}\";")
}

/// `--flag` -> IPC command, for window-manager hotkeys (`bind = SUPER, F9, exec, hypr-mirage-ui --next`).
#[cfg(target_os = "linux")]
const REMOTE: [(&str, &str); 4] = [
    ("--next", "nextWallpaper"),
    ("--toggle-pause", "togglePause"),
    ("--toggle-mute", "toggleMute"),
    ("--stop", "stopWallpaper"),
];

#[cfg(target_os = "linux")]
fn remote_socket() -> std::path::PathBuf {
    backend::runtime_dir().join("ui.sock")
}

/// True when a running UI took the command.
#[cfg(target_os = "linux")]
fn send_remote(cmd: &str) -> bool {
    use std::io::Write;
    std::os::unix::net::UnixStream::connect(remote_socket())
        .and_then(|mut s| s.write_all(format!("{cmd}\n").as_bytes()))
        .is_ok()
}

/// Accepts the four hotkey commands on `ui.sock` (the runtime dir is private to the user).
#[cfg(target_os = "linux")]
fn listen_remote(proxy: &tao::event_loop::EventLoopProxy<UserEvent>) {
    use std::io::{BufRead, BufReader, Read};
    // The single-instance lock is held, so any socket file left here is stale.
    let _ = std::fs::remove_file(remote_socket());
    let Ok(listener) = std::os::unix::net::UnixListener::bind(remote_socket()) else {
        return;
    };
    let proxy = proxy.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if BufReader::new(stream.take(64)).read_line(&mut line).is_ok() {
                let cmd = line.trim();
                if REMOTE.iter().any(|(_, c)| *c == cmd) {
                    let _ = proxy.send_event(UserEvent::Ipc(format!("{{\"cmd\":\"{cmd}\"}}")));
                }
            }
        }
    });
}

/// Routes `create*` IPC commands to the creator. Returns false for ones the backend owns.
#[cfg(target_os = "linux")]
fn handle_create(body: &str, creator: &mut creator::Creator, notify: &creator::Notify) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let spec = || serde_json::from_value::<creator::EditSpec>(v["spec"].clone()).ok();
    let bad = || notify(serde_json::json!({"type": "error", "error": "Invalid edit settings"}));
    match v["cmd"].as_str() {
        Some("createProbe") => {
            if let Some(p) = v["path"].as_str() {
                creator.probe(p.into(), notify);
            }
        }
        Some("createPreview") => match spec() {
            Some(s) => creator.preview(
                &s,
                v["at"].as_f64().unwrap_or(0.0),
                v["seq"].as_u64().unwrap_or(0),
                notify,
            ),
            None => bad(),
        },
        Some("createExport") => match spec() {
            Some(s) => creator.export(s, &backend::data_dir().join("library"), notify),
            None => bad(),
        },
        Some("createCancel") => creator.cancel(v["id"].as_u64().unwrap_or(0)),
        _ => return false,
    }
    true
}

#[cfg(target_os = "linux")]
fn push(webview: &WebView, backend: &mut backend::Backend) {
    match serde_json::to_string(&backend.snapshot()) {
        Ok(json) => {
            if let Err(err) = webview.evaluate_script(&format!("window.__mirageState({json});")) {
                tracing::warn!(%err, "push state failed");
            }
        }
        Err(err) => tracing::warn!(%err, "snapshot serialization failed"),
    }
}

#[cfg(target_os = "linux")]
/// `RUST_LOG=debug` (or `hypr_mirage=debug`): the most verbose level named wins; default `info`.
fn log_level() -> tracing::Level {
    let spec = std::env::var("RUST_LOG").unwrap_or_default();
    [
        ("trace", tracing::Level::TRACE),
        ("debug", tracing::Level::DEBUG),
        ("info", tracing::Level::INFO),
        ("warn", tracing::Level::WARN),
        ("error", tracing::Level::ERROR),
    ]
    .into_iter()
    .find(|(name, _)| spec.split([',', '=']).any(|p| p.trim() == *name))
    .map_or(tracing::Level::INFO, |(_, l)| l)
}

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt().with_max_level(log_level()).init();

    // Hotkey commands: hand them to the running UI, or run them here when it is closed.
    let remote = REMOTE
        .iter()
        .find(|(flag, _)| std::env::args().any(|a| a == *flag));
    if let Some((_, cmd)) = remote
        && send_remote(cmd)
    {
        return std::process::ExitCode::SUCCESS;
    }

    // One UI (or one --restore) at a time: two would write workers.json over each other.
    let _ = std::fs::create_dir_all(backend::runtime_dir());
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(backend::runtime_dir().join("ui.lock"))
        .ok();
    if lock.as_ref().is_some_and(|f| f.try_lock().is_err()) {
        tracing::info!("another hypr-mirage-ui is running; exiting");
        return std::process::ExitCode::SUCCESS;
    }

    let previews = thumbs::Previews::default();
    let mut backend = backend::Backend::load(std::sync::Arc::clone(&previews));

    if let Some((_, cmd)) = remote {
        let _ = backend.handle(&format!("{{\"cmd\":\"{cmd}\"}}"));
        return std::process::ExitCode::SUCCESS;
    }

    if std::env::args().any(|a| a == "--restore") {
        backend.restore();
        return std::process::ExitCode::SUCCESS;
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    // Test hook: `MIRAGE_UI_SIZE=700x900` opens the window at that size.
    let size = std::env::var("MIRAGE_UI_SIZE")
        .ok()
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))
        })
        .unwrap_or((1360.0, 860.0));
    let window = match WindowBuilder::new()
        .with_title("hypr-mirage")
        .with_inner_size(LogicalSize::new(size.0, size.1))
        .with_min_inner_size(LogicalSize::new(420.0, 480.0))
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(err) => {
            eprintln!("window: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let Some(vbox) = window.default_vbox() else {
        eprintln!("no GTK container (needs a GTK-backed window)");
        return std::process::ExitCode::FAILURE;
    };

    let jobs = thumbs::spawn_workers();
    let proto_previews = std::sync::Arc::clone(&previews);
    let ipc_proxy = proxy.clone();
    let webview = match WebViewBuilder::new()
        .with_background_color((28, 31, 36, 255))
        .with_initialization_script(init_script(backend.language()))
        .with_asynchronous_custom_protocol("mirage".into(), move |_id, req, responder| {
            thumbs::serve(&proto_previews, &jobs, &req, responder);
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.into_body()));
        })
        .with_url("mirage://localhost/index.html")
        .build_gtk(vbox)
    {
        Ok(w) => w,
        Err(err) => {
            eprintln!("webview: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };

    if let Ok(js) = std::env::var("MIRAGE_UI_EVAL") {
        let p = proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let _ = p.send_event(UserEvent::Eval(js));
        });
    }
    listen_remote(&proxy);
    let mut creator = creator::Creator::default();
    let notify: creator::Notify = {
        let p = proxy.clone();
        std::sync::Arc::new(move |v| {
            let _ = p.send_event(UserEvent::Create(v));
        })
    };
    let mut last_status = String::new();
    event_loop.run(move |event, _, flow| {
        *flow =
            ControlFlow::WaitUntil(std::time::Instant::now() + std::time::Duration::from_secs(2));
        match event {
            Event::UserEvent(UserEvent::Ipc(body)) => {
                if body.contains("\"cmd\":\"create") && handle_create(&body, &mut creator, &notify)
                {
                    return;
                }
                if let Some((dialog, target)) = backend.handle(&body) {
                    let p = proxy.clone();
                    std::thread::spawn(move || {
                        let path = backend::pick(&dialog);
                        let _ = p.send_event(UserEvent::Picked(backend::Picked { target, path }));
                    });
                }
                push(&webview, &mut backend);
            }
            Event::UserEvent(UserEvent::Eval(js)) => {
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(UserEvent::Picked(p)) if p.target == "create" => {
                if let Some(path) = p.path {
                    creator.probe(path, &notify);
                }
            }
            Event::UserEvent(UserEvent::Create(v)) => {
                let done = v["type"] == "state" && v["state"] != "running";
                if done && let Some(id) = v["id"].as_u64() {
                    creator.finished(id);
                }
                if let Ok(json) = serde_json::to_string(&v) {
                    let _ = webview.evaluate_script(&format!(
                        "window.__mirageCreate&&window.__mirageCreate({json});"
                    ));
                }
                if done && v["state"] == "done" {
                    backend.refresh_library();
                    push(&webview, &mut backend);
                }
            }
            Event::UserEvent(UserEvent::Picked(p)) => {
                backend.picked(p);
                push(&webview, &mut backend);
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                backend.poll();
                let status = backend.status().to_string();
                if status != last_status {
                    let _ = webview.evaluate_script(&format!("window.__mirageStatus({status});"));
                    last_status = status;
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                creator.cancel_all();
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("hypr-mirage-ui only runs on Linux");
}
