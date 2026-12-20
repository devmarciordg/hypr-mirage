//! Custom `mirage://` protocol: serves the interface files and ffmpeg-made thumbnails.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};

use wry::RequestAsyncResponder;
use wry::http::{Request, Response, StatusCode, header};

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLE_CSS: &str = include_str!("../web/style.css");
const APP_JS: &str = include_str!("../web/app.js");
const I18N_JS: &str = include_str!("../web/i18n.js");
const LOGO_SVG: &str = include_str!("../web/logo.svg");
/// Embedded font by request path (`fonts/<name>`).
fn font(path: &str) -> Option<&'static [u8]> {
    let name = path.strip_prefix("fonts/")?;
    FONTS.iter().find(|(k, _)| *k == name).map(|(_, b)| *b)
}

/// Embedded fonts, served under `fonts/<name>`.
const FONTS: [(&str, &[u8]); 5] = [
    (
        "BarlowCondensed-SemiBold.woff2",
        include_bytes!("../web/fonts/BarlowCondensed-SemiBold.woff2"),
    ),
    (
        "BarlowCondensed-Bold.woff2",
        include_bytes!("../web/fonts/BarlowCondensed-Bold.woff2"),
    ),
    (
        "Archivo-Regular.woff2",
        include_bytes!("../web/fonts/Archivo-Regular.woff2"),
    ),
    (
        "Archivo-Bold.woff2",
        include_bytes!("../web/fonts/Archivo-Bold.woff2"),
    ),
    (
        "AzeretMono.woff2",
        include_bytes!("../web/fonts/AzeretMono.woff2"),
    ),
];

/// Wallpaper key -> media file (the only paths the webview may make us read).
pub type Previews = Arc<RwLock<HashMap<String, PathBuf>>>;

pub struct Job {
    key: String,
    media: PathBuf,
    responder: RequestAsyncResponder,
}

pub fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

pub fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("hypr-mirage")
}

fn respond(
    r: RequestAsyncResponder,
    status: StatusCode,
    mime: &str,
    body: impl Into<Cow<'static, [u8]>>,
) {
    let res = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .body(body.into())
        .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])));
    r.respond(res);
}

/// Three workers: ffmpeg per thumbnail, never on the UI thread.
pub fn spawn_workers() -> Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    let rx: Arc<Mutex<Receiver<Job>>> = Arc::new(Mutex::new(rx));
    for _ in 0..3 {
        let rx = Arc::clone(&rx);
        std::thread::spawn(move || {
            loop {
                let job = match rx.lock() {
                    Ok(guard) => guard.recv(),
                    Err(_) => return,
                };
                let Ok(job) = job else { return };
                match thumbnail(&job.key, &job.media) {
                    Some(jpeg) => respond(job.responder, StatusCode::OK, "image/jpeg", jpeg),
                    None => respond(
                        job.responder,
                        StatusCode::NOT_FOUND,
                        "text/plain",
                        &b"no thumbnail"[..],
                    ),
                }
            }
        });
    }
    tx
}

fn thumbnail(key: &str, media: &std::path::Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(media).ok()?;
    let stamp = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let dir = cache_dir().join("thumbs");
    std::fs::create_dir_all(&dir).ok()?;
    let out = dir.join(format!(
        "{:016x}.jpg",
        fnv(&format!("{key}{stamp}{}", meta.len()))
    ));
    if let Ok(bytes) = std::fs::read(&out)
        && !bytes.is_empty()
    {
        return Some(bytes);
    }
    // Second try without -ss: images and sub-second clips have no frame at 1 s.
    for seek in [Some("1"), None] {
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-nostdin", "-loglevel", "error", "-y"]);
        if let Some(s) = seek {
            cmd.args(["-ss", s]);
        }
        let ok = cmd
            .arg("-i")
            .arg(media)
            .args([
                "-frames:v",
                "1",
                "-vf",
                "scale=384:216:force_original_aspect_ratio=increase,crop=384:216",
                "-q:v",
                "5",
            ])
            .arg(&out)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok
            && let Ok(bytes) = std::fs::read(&out)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn serve(
    previews: &Previews,
    jobs: &Sender<Job>,
    req: &Request<Vec<u8>>,
    responder: RequestAsyncResponder,
) {
    let path = req.uri().path().trim_start_matches('/');
    match path {
        "" | "index.html" => {
            // A file named like markup must not become script: no inline script, no remote origin.
            let res = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(
                    "Content-Security-Policy",
                    "default-src 'self' mirage:; script-src 'self' mirage:; style-src 'self' mirage: 'unsafe-inline'; \
                     img-src 'self' mirage: data: blob:; media-src 'self' mirage: blob:; font-src 'self' mirage: data:; \
                     object-src 'none'; base-uri 'none'",
                )
                .body(Cow::Borrowed(INDEX_HTML.as_bytes()))
                .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])));
            responder.respond(res);
        }
        "style.css" => respond(
            responder,
            StatusCode::OK,
            "text/css; charset=utf-8",
            STYLE_CSS.as_bytes(),
        ),
        "app.js" => respond(
            responder,
            StatusCode::OK,
            "application/javascript; charset=utf-8",
            APP_JS.as_bytes(),
        ),
        "i18n.js" => respond(
            responder,
            StatusCode::OK,
            "application/javascript; charset=utf-8",
            I18N_JS.as_bytes(),
        ),
        f if font(f).is_some() => respond(
            responder,
            StatusCode::OK,
            "font/woff2",
            font(f).unwrap_or_default(),
        ),
        "logo.svg" => respond(
            responder,
            StatusCode::OK,
            "image/svg+xml",
            LOGO_SVG.as_bytes(),
        ),
        other => {
            let Some(raw) = other.strip_prefix("thumb/") else {
                return respond(
                    responder,
                    StatusCode::NOT_FOUND,
                    "text/plain",
                    &b"not found"[..],
                );
            };
            let key = percent_decode(raw);
            let media = previews.read().ok().and_then(|m| m.get(&key).cloned());
            match media {
                Some(media) => {
                    let _ = jobs.send(Job {
                        key,
                        media,
                        responder,
                    });
                }
                None => respond(
                    responder,
                    StatusCode::NOT_FOUND,
                    "text/plain",
                    &b"unknown preview"[..],
                ),
            }
        }
    }
}
