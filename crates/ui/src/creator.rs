//! Wallpaper creator: trim, seamless loop, fit to a monitor, colour and speed, exported with ffmpeg
//! into the library as `<slug>/{video.mp4,project.json}`.
//!
//! Everything that builds ffmpeg arguments is pure (`build_args`, `preview_args`, `loop_plan`) and
//! unit-tested. User text never reaches a shell or a filter graph: the filter only holds numbers
//! this module formats, and the source path goes as `file:<abs>`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use serde_json::{Value, json};

pub type Notify = Arc<dyn Fn(Value) + Send + Sync>;

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp"];

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct EditSpec {
    pub src: String,
    pub is_image: bool,
    pub has_audio: bool,
    /// Source duration in seconds (from the probe); bounds `end`.
    pub duration: f64,
    pub src_fps: f64,
    pub image_secs: f64,
    pub start: f64,
    pub end: f64,
    pub speed: f64,
    pub width: u32,
    pub height: u32,
    /// "fill" | "fit" | "stretch"
    pub fit: String,
    pub focus_x: f64,
    pub focus_y: f64,
    pub fps: u32,
    pub brightness: f64,
    pub contrast: f64,
    pub saturation: f64,
    pub loop_fade: f64,
    pub audio: bool,
    /// "balanced" | "high"
    pub quality: String,
    pub title: String,
}

impl Default for EditSpec {
    fn default() -> Self {
        Self {
            src: String::new(),
            is_image: false,
            has_audio: false,
            duration: 0.0,
            src_fps: 30.0,
            image_secs: 10.0,
            start: 0.0,
            end: 0.0,
            speed: 1.0,
            width: 1920,
            height: 1080,
            fit: "fill".into(),
            focus_x: 0.5,
            focus_y: 0.5,
            fps: 30,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            loop_fade: 1.0,
            audio: false,
            quality: "balanced".into(),
            title: String::new(),
        }
    }
}

fn in_range(name: &str, x: f64, lo: f64, hi: f64) -> Result<(), String> {
    if x.is_finite() && (lo..=hi).contains(&x) {
        Ok(())
    } else {
        Err(format!("{name} must be between {lo} and {hi}"))
    }
}

impl EditSpec {
    /// Rejects out-of-range values so `build_args` only ever formats sane numbers.
    pub fn validate(&self) -> Result<(), String> {
        let src = Path::new(&self.src);
        if !src.is_absolute() || !src.is_file() {
            return Err("Source file not found".into());
        }
        if self.is_image {
            in_range("image length", self.image_secs, 5.0, 60.0)?;
        } else {
            in_range("start", self.start, 0.0, self.duration.max(0.0))?;
            in_range(
                "end",
                self.end,
                self.start + 1.0,
                self.duration.max(self.start + 1.0),
            )?;
            in_range("speed", self.speed, 0.25, 4.0)?;
            let d = (self.end - self.start) / self.speed;
            in_range("output length", d, 1.0, 600.0)?;
        }
        in_range("width", f64::from(self.width), 320.0, 7680.0)?;
        in_range("height", f64::from(self.height), 240.0, 4320.0)?;
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err("Width and height must be even".into());
        }
        if !["fill", "fit", "stretch"].contains(&self.fit.as_str()) {
            return Err("Unknown fit mode".into());
        }
        if !["balanced", "high", "compact"].contains(&self.quality.as_str()) {
            return Err("Unknown quality".into());
        }
        in_range("focus x", self.focus_x, 0.0, 1.0)?;
        in_range("focus y", self.focus_y, 0.0, 1.0)?;
        in_range("fps", f64::from(self.fps), 1.0, 60.0)?;
        in_range("brightness", self.brightness, -0.3, 0.3)?;
        in_range("contrast", self.contrast, 0.5, 2.0)?;
        in_range("saturation", self.saturation, 0.0, 2.0)?;
        in_range("loop fade", self.loop_fade, 0.0, 3.0)?;
        let t = self.title.trim();
        if t.is_empty() || t.chars().count() > 80 {
            return Err("Title must be 1 to 80 characters".into());
        }
        Ok(())
    }

    /// Length of the clip after trimming, before speed.
    fn len_in(&self) -> f64 {
        if self.is_image {
            self.image_secs
        } else {
            self.end - self.start
        }
    }

    fn speed(&self) -> f64 {
        if self.is_image { 1.0 } else { self.speed }
    }

    fn keep_audio(&self) -> bool {
        self.audio && self.has_audio && !self.is_image
    }
}

/// Formats a number for ffmpeg: at most 3 decimals, no trailing zeros.
fn n(x: f64) -> String {
    let s = format!("{x:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[derive(Debug, PartialEq)]
pub struct LoopPlan {
    /// Output length before the crossfade removes its overlap.
    pub d: f64,
    pub fade: f64,
    pub offset: f64,
    pub out_dur: f64,
}

/// Crossfade the end into the start: the last `fade` seconds blend with the first ones.
pub fn loop_plan(len_in: f64, speed: f64, fade: f64) -> LoopPlan {
    let d = len_in / speed;
    let mut f = fade.min(d / 3.0);
    if f < 0.05 {
        f = 0.0;
    }
    if f == 0.0 {
        return LoopPlan {
            d,
            fade: 0.0,
            offset: 0.0,
            out_dur: d,
        };
    }
    LoopPlan {
        d,
        fade: f,
        offset: d - 2.0 * f,
        out_dur: d - f,
    }
}

/// Chain of `atempo` filters (each accepts 0.5..=2).
fn atempo_chain(speed: f64) -> String {
    let mut s = speed;
    let mut parts = Vec::new();
    while s > 2.0 {
        parts.push("atempo=2".to_owned());
        s /= 2.0;
    }
    while s < 0.5 {
        parts.push("atempo=0.5".to_owned());
        s /= 0.5;
    }
    if (s - 1.0).abs() > 1e-6 {
        parts.push(format!("atempo={}", n(s)));
    }
    parts.join(",")
}

/// Scale, crop or pad to the target, then colour. Shared by export and preview.
fn frame_chain(spec: &EditSpec) -> String {
    let (w, h) = (spec.width, spec.height);
    let mut f = match spec.fit.as_str() {
        "fit" => format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black"
        ),
        "stretch" => format!("scale={w}:{h}"),
        _ => format!(
            "scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}:(iw-{w})*{fx}:(ih-{h})*{fy}",
            fx = n(spec.focus_x),
            fy = n(spec.focus_y)
        ),
    };
    f.push_str(",setsar=1");
    if spec.brightness != 0.0 || spec.contrast != 1.0 || spec.saturation != 1.0 {
        f.push_str(&format!(
            ",eq=brightness={}:contrast={}:saturation={}",
            n(spec.brightness),
            n(spec.contrast),
            n(spec.saturation)
        ));
    }
    f
}

/// Arguments for the export. `part` is the temporary output path.
pub fn build_args(spec: &EditSpec, nvenc: bool, part: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]
        .map(str::to_owned)
        .into();
    let input = format!("file:{}", spec.src);
    if spec.is_image {
        a.extend(
            [
                "-loop",
                "1",
                "-framerate",
                &spec.fps.to_string(),
                "-t",
                &n(spec.image_secs),
                "-i",
                &input,
            ]
            .map(str::to_owned),
        );
    } else {
        a.extend(["-ss", &n(spec.start), "-t", &n(spec.len_in()), "-i", &input].map(str::to_owned));
    }

    let speed = spec.speed();
    let plan = loop_plan(
        spec.len_in(),
        speed,
        if spec.is_image { 0.0 } else { spec.loop_fade },
    );
    let mut g = format!(
        "[0:v]setpts=(PTS-STARTPTS)/{},fps={},{},format=yuv420p",
        n(speed),
        spec.fps,
        frame_chain(spec)
    );
    if plan.fade > 0.0 {
        let f = n(plan.fade);
        g.push_str(&format!(
            ",split[a][b];[a]trim=start={f},setpts=PTS-STARTPTS,settb=AVTB[m];\
             [b]trim=end={f},setpts=PTS-STARTPTS,settb=AVTB[h];\
             [m][h]xfade=transition=fade:duration={f}:offset={},format=yuv420p[v]",
            n(plan.offset)
        ));
    } else {
        g.push_str("[v]");
    }
    let audio = spec.keep_audio();
    if audio {
        let mut ch = String::from("[0:a]asetpts=PTS-STARTPTS");
        let tempo = atempo_chain(speed);
        if !tempo.is_empty() {
            ch.push(',');
            ch.push_str(&tempo);
        }
        ch.push_str(",aresample=48000");
        if plan.fade > 0.0 {
            let f = n(plan.fade);
            ch.push_str(&format!(
                ",asplit[x][y];[x]atrim=start={f},asetpts=PTS-STARTPTS[am];\
                 [y]atrim=end={f},asetpts=PTS-STARTPTS[ah];[am][ah]acrossfade=d={f}:c1=tri:c2=tri[aout]"
            ));
        } else {
            ch.push_str("[aout]");
        }
        g.push(';');
        g.push_str(&ch);
    }
    a.extend(["-filter_complex".to_owned(), g, "-map".into(), "[v]".into()]);
    if audio {
        a.extend(["-map", "[aout]", "-c:a", "aac", "-b:a", "160k"].map(str::to_owned));
    } else {
        a.push("-an".into());
    }

    let high = spec.quality == "high";
    // "compact" is H.265: 30-45% smaller files at the same look, but decoding it in hardware needs a newer GPU.
    let hevc = spec.quality == "compact";
    if nvenc {
        a.extend(
            [
                "-c:v",
                if hevc { "hevc_nvenc" } else { "h264_nvenc" },
                "-preset",
                "p5",
                "-tune",
                "hq",
                "-rc",
                "vbr",
                "-cq",
                if high {
                    "19"
                } else if hevc {
                    "23"
                } else {
                    "21"
                },
                "-b:v",
                "0",
                "-profile:v",
                if hevc { "main" } else { "high" },
                "-bf",
                "2",
            ]
            .map(str::to_owned),
        );
    } else if hevc {
        a.extend(["-c:v", "libx265", "-preset", "medium", "-crf", "26"].map(str::to_owned));
    } else {
        a.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-crf",
                if high { "18" } else { "20" },
                "-sc_threshold",
                "0",
                "-profile:v",
                "high",
            ]
            .map(str::to_owned),
        );
    }
    if hevc {
        // Players need the `hvc1` tag to open H.265 in MP4.
        a.extend(["-tag:v", "hvc1"].map(str::to_owned));
    }
    // A loop never seeks: long GOPs shrink the file 5-15%.
    a.extend(["-pix_fmt", "yuv420p", "-g", &(spec.fps * 10).to_string()].map(str::to_owned));
    a.extend(
        [
            "-movflags",
            "+faststart",
            "-map_metadata",
            "-1",
            "-progress",
            "pipe:1",
            "-nostats",
            "-f",
            "mp4",
        ]
        .map(str::to_owned),
    );
    a.push(part.display().to_string());
    a
}

/// One JPEG frame at `at` seconds into the trimmed clip, written to stdout.
pub fn preview_args(spec: &EditSpec, at: f64) -> Vec<String> {
    let t = if spec.is_image {
        0.0
    } else {
        spec.start + at.clamp(0.0, spec.len_in())
    };
    let mut a: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error"]
        .map(str::to_owned)
        .into();
    a.extend([
        "-ss".to_owned(),
        n(t),
        "-i".into(),
        format!("file:{}", spec.src),
    ]);
    a.extend([
        "-frames:v".to_owned(),
        "1".into(),
        "-vf".into(),
        format!("{},scale=640:-2", frame_chain(spec)),
        "-f".into(),
        "image2pipe".into(),
        "-c:v".into(),
        "mjpeg".into(),
        "-q:v".into(),
        "4".into(),
        "-".into(),
    ]);
    a
}

pub fn slugify(title: &str) -> String {
    let mut s = String::new();
    for c in title.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_owned();
    if s.is_empty() { "wallpaper".into() } else { s }
}

fn unique_dir(root: &Path, slug: &str) -> PathBuf {
    let mut p = root.join(slug);
    let mut i = 2;
    while p.exists() {
        p = root.join(format!("{slug}-{i}"));
        i += 1;
    }
    p
}

/// `out_time_us=…` and `speed=…` lines from `-progress`.
pub fn parse_progress(line: &str) -> Option<(&str, &str)> {
    line.split_once('=')
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= c.len() {
                out.push(char::from(T[((v >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---- running ffmpeg -----------------------------------------------------------------------

fn nvenc_ok() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=black:s=256x144:d=0.1",
                "-frames:v",
                "1",
                "-c:v",
                "h264_nvenc",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn parse_rate(r: &str) -> f64 {
    match r.split_once('/') {
        Some((a, b)) => {
            let (a, b) = (
                a.parse::<f64>().unwrap_or(0.0),
                b.parse::<f64>().unwrap_or(0.0),
            );
            if b > 0.0 { a / b } else { 0.0 }
        }
        None => r.parse().unwrap_or(0.0),
    }
}

fn probe(path: &Path) -> Result<Value, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type,width,height,avg_frame_rate,color_transfer",
            "-of",
            "json",
        ])
        .arg(format!("file:{}", path.display()))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffprobe not available: {e}"))?;
    let v: Value =
        serde_json::from_slice(&out.stdout).map_err(|_| "Not a readable media file".to_owned())?;
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .ok_or("No video stream in this file")?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_image = IMAGE_EXT.contains(&ext.as_str());
    let duration: f64 = v["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse().ok())
        .unwrap_or(0.0);
    let fps = parse_rate(video["avg_frame_rate"].as_str().unwrap_or("0/1"));
    let hdr = matches!(
        video["color_transfer"].as_str(),
        Some("smpte2084" | "arib-std-b67")
    );
    Ok(json!({
        "path": path.display().to_string(),
        "duration": duration,
        "width": video["width"], "height": video["height"],
        "fps": if fps > 0.0 { fps } else { 30.0 },
        "hasAudio": streams.iter().any(|s| s["codec_type"] == "audio"),
        "isImage": is_image,
        "hdr": hdr,
        "encoder": if nvenc_ok() { "h264_nvenc" } else { "libx264" },
    }))
}

struct Running {
    id: u64,
    child: Arc<Mutex<Option<Child>>>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Creator {
    next_id: u64,
    running: Option<Running>,
}

impl Creator {
    pub fn probe(&self, path: PathBuf, notify: &Notify) {
        let notify = notify.clone();
        std::thread::spawn(move || {
            notify(match probe(&path) {
                Ok(mut v) => {
                    v["type"] = json!("probe");
                    v
                }
                Err(error) => json!({"type": "error", "error": error}),
            });
        });
    }

    pub fn preview(&self, spec: &EditSpec, at: f64, seq: u64, notify: &Notify) {
        if let Err(error) = spec.validate() {
            return notify(json!({"type": "error", "error": error}));
        }
        let args = preview_args(spec, at);
        let notify = notify.clone();
        std::thread::spawn(move || {
            let out = Command::new("ffmpeg")
                .args(&args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            notify(match out {
                Ok(o) if o.status.success() && !o.stdout.is_empty() => json!({
                    "type": "preview", "seq": seq,
                    "url": format!("data:image/jpeg;base64,{}", base64(&o.stdout)),
                }),
                _ => json!({"type": "error", "error": "Could not render a preview frame"}),
            });
        });
    }

    /// Starts an export. One job at a time.
    pub fn export(&mut self, mut spec: EditSpec, library: &Path, notify: &Notify) {
        if self.running.is_some() {
            return notify(json!({"type": "error", "error": "An export is already running"}));
        }
        if let Err(error) = spec.validate() {
            return notify(json!({"type": "error", "error": error}));
        }
        spec.title = spec.title.trim().to_owned();
        let dir = unique_dir(library, &slugify(&spec.title));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return notify(
                json!({"type": "error", "error": format!("Cannot create {}: {e}", dir.display())}),
            );
        }
        self.next_id += 1;
        let id = self.next_id;
        let child = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(Running {
            id,
            child: child.clone(),
            cancel: cancel.clone(),
        });
        let notify = notify.clone();
        std::thread::spawn(move || {
            let result = run_job(id, &spec, &dir, &child, &cancel, &notify);
            let ok = result.is_ok();
            if !ok {
                // `dir` was created for this job a moment ago and holds only its partial output.
                let _ = std::fs::remove_dir_all(&dir);
            }
            let state = match (&result, cancel.load(Ordering::SeqCst)) {
                (Ok(()), _) => "done",
                (Err(_), true) => "cancelled",
                (Err(_), false) => "failed",
            };
            notify(json!({
                "type": "state", "id": id, "state": state,
                "path": dir.display().to_string(),
                "error": result.err(),
            }));
        });
    }

    pub fn cancel(&self, id: u64) {
        if let Some(r) = self.running.as_ref().filter(|r| r.id == id) {
            r.cancel.store(true, Ordering::SeqCst);
            if let Ok(mut c) = r.child.lock()
                && let Some(ch) = c.as_mut()
            {
                let _ = ch.kill();
            }
        }
    }

    pub fn cancel_all(&self) {
        if let Some(r) = &self.running {
            self.cancel(r.id);
        }
    }

    /// Call on the terminal `state` event so the next export can start.
    pub fn finished(&mut self, id: u64) {
        if self.running.as_ref().is_some_and(|r| r.id == id) {
            self.running = None;
        }
    }
}

fn run_job(
    id: u64,
    spec: &EditSpec,
    dir: &Path,
    slot: &Arc<Mutex<Option<Child>>>,
    cancel: &AtomicBool,
    notify: &Notify,
) -> Result<(), String> {
    let part = dir.join("video.mp4.part");
    let out_total = {
        let p = loop_plan(
            spec.len_in(),
            spec.speed(),
            if spec.is_image { 0.0 } else { spec.loop_fade },
        );
        p.out_dur
    };
    let mut nvenc = nvenc_ok();
    loop {
        let log = std::fs::File::create(crate::thumbs::cache_dir().join("create.log"))
            .map_or_else(|_| Stdio::null(), Stdio::from);
        let mut child = Command::new("nice")
            .args(["-n", "10", "ffmpeg"])
            .args(build_args(spec, nvenc, &part))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .map_err(|e| format!("Cannot start ffmpeg: {e}"))?;
        let stdout = child.stdout.take().ok_or("no ffmpeg output")?;
        *slot.lock().map_err(|_| "lock")? = Some(child);
        if cancel.load(Ordering::SeqCst)
            && let Some(c) = slot.lock().map_err(|_| "lock")?.as_mut()
        {
            let _ = c.kill();
        }
        let mut last = std::time::Instant::now();
        let mut speed = String::new();
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Some((k, v)) = parse_progress(&line) else {
                continue;
            };
            match k {
                "speed" => v.trim().clone_into(&mut speed),
                "out_time_us" if last.elapsed().as_millis() >= 500 => {
                    last = std::time::Instant::now();
                    let sec = v.trim().parse::<f64>().unwrap_or(0.0) / 1e6;
                    let sp = speed.trim_end_matches('x').parse::<f64>().unwrap_or(0.0);
                    let eta = if sp > 0.0 {
                        ((out_total - sec) / sp).max(0.0)
                    } else {
                        0.0
                    };
                    notify(json!({
                        "type": "progress", "id": id,
                        "pct": (sec / out_total * 100.0).clamp(0.0, 99.0),
                        "speed": sp, "etaSec": eta,
                    }));
                }
                _ => {}
            }
        }
        let status = {
            let taken = slot.lock().map_err(|_| "lock")?.take();
            taken
                .ok_or("ffmpeg vanished")?
                .wait()
                .map_err(|e| e.to_string())?
        };
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelled".into());
        }
        if status.success() {
            break;
        }
        if nvenc {
            nvenc = false; // hardware encoder refused this job: retry once on the CPU
            continue;
        }
        return Err("ffmpeg failed (see ~/.cache/hypr-mirage/create.log)".into());
    }
    std::fs::rename(&part, dir.join("video.mp4")).map_err(|e| e.to_string())?;
    let project = json!({
        "type": "video", "file": "video.mp4", "title": spec.title,
        "mirage": { "width": spec.width, "height": spec.height, "fit": spec.fit, "fps": spec.fps },
    });
    std::fs::write(dir.join("project.json"), project.to_string()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> EditSpec {
        EditSpec {
            src: "/tmp/in put;rm -rf x.mp4".into(),
            duration: 12.0,
            start: 1.0,
            end: 9.0,
            ..EditSpec::default()
        }
    }

    #[test]
    fn loop_plan_numbers() {
        let p = loop_plan(12.0, 1.0, 1.0);
        assert_eq!((p.offset, p.out_dur), (10.0, 11.0));
        let p = loop_plan(12.0, 2.0, 1.0);
        assert_eq!((p.offset, p.out_dur), (4.0, 5.0));
        assert_eq!(loop_plan(3.0, 1.0, 2.0).fade, 1.0);
        assert_eq!(loop_plan(10.0, 1.0, 0.0).out_dur, 10.0);
    }

    #[test]
    fn number_format() {
        assert_eq!(n(1.0), "1");
        assert_eq!(n(0.5), "0.5");
        assert_eq!(n(0.1 + 0.2), "0.3");
    }

    #[test]
    fn args_keep_path_whole_and_have_no_shell() {
        let a = build_args(&spec(), true, Path::new("/o/video.mp4.part"));
        assert!(a.contains(&"file:/tmp/in put;rm -rf x.mp4".to_owned()));
        assert!(a.iter().all(|x| x != "sh" && x != "-c"));
        assert!(a.contains(&"-an".to_owned()));
        assert!(a.contains(&"h264_nvenc".to_owned()));
        let g = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(g.contains("xfade=transition=fade:duration=1:offset=6"));
        assert!(g.contains("crop=1920:1080:(iw-1920)*0.5:(ih-1080)*0.5"));
        assert!(!g.contains("eq="));
        assert_eq!(a.last().unwrap(), "/o/video.mp4.part");
    }

    #[test]
    fn no_loop_means_no_xfade_and_cpu_encoder() {
        let mut s = spec();
        s.loop_fade = 0.0;
        s.brightness = 0.1;
        let a = build_args(&s, false, Path::new("/o/p"));
        let g = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(!g.contains("xfade") && g.contains("eq=brightness=0.1"));
        assert!(a.contains(&"libx264".to_owned()));
    }

    #[test]
    fn audio_is_mapped_only_when_asked_and_present() {
        let mut s = spec();
        s.audio = true;
        assert!(build_args(&s, false, Path::new("/o")).contains(&"-an".to_owned()));
        s.has_audio = true;
        s.speed = 4.0;
        let a = build_args(&s, false, Path::new("/o"));
        assert!(a.contains(&"[aout]".to_owned()) && !a.contains(&"-an".to_owned()));
        assert_eq!(atempo_chain(4.0), "atempo=2,atempo=2");
        assert_eq!(atempo_chain(0.25), "atempo=0.5,atempo=0.5");
    }

    #[test]
    fn validate_rejects_bad_values() {
        let mut s = spec();
        assert!(s.validate().is_err()); // file does not exist
        s.src = std::env::current_exe().unwrap().display().to_string();
        s.title = "x".into();
        assert!(s.validate().is_ok());
        s.speed = 9.0;
        assert!(s.validate().is_err());
        s.speed = 1.0;
        s.width = 1921;
        assert!(s.validate().is_err());
    }

    #[test]
    fn slug_and_base64() {
        assert_eq!(slugify("  Neon Rain! 2 "), "neon-rain-2");
        assert_eq!(slugify("???"), "wallpaper");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    /// Needs ffmpeg and ffprobe: `cargo test -p hypr-mirage-ui -- --ignored real_export`.
    #[test]
    #[ignore = "runs real ffmpeg"]
    fn real_export() {
        let dir = std::env::temp_dir().join(format!("mirage-creator-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.mp4");
        let ok = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:sample_rate=48000",
                "-t",
                "10",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        for (nvenc, audio) in [(true, false), (false, true)] {
            let out = dir.join(format!("out-{nvenc}.mp4"));
            let s = EditSpec {
                src: src.display().to_string(),
                has_audio: true,
                audio,
                duration: 10.0,
                start: 1.0,
                end: 9.0,
                title: "t".into(),
                ..EditSpec::default()
            };
            s.validate().unwrap();
            let st = Command::new("ffmpeg")
                .args(build_args(&s, nvenc, &out))
                .stdout(Stdio::null())
                .status()
                .unwrap();
            assert!(st.success(), "ffmpeg failed nvenc={nvenc}");
            let info = Command::new("ffprobe")
                .args(["-v", "error", "-show_entries",
                    "stream=codec_type,codec_name,width,height,r_frame_rate,pix_fmt:format=duration", "-of", "json"])
                .arg(&out)
                .output()
                .unwrap();
            let v: Value = serde_json::from_slice(&info.stdout).unwrap();
            let streams = v["streams"].as_array().unwrap();
            let vid = streams.iter().find(|x| x["codec_type"] == "video").unwrap();
            assert_eq!(vid["codec_name"], "h264");
            assert_eq!(
                (vid["width"].as_u64(), vid["height"].as_u64()),
                (Some(1920), Some(1080))
            );
            assert_eq!(vid["r_frame_rate"], "30/1");
            assert_eq!(vid["pix_fmt"], "yuv420p");
            assert_eq!(streams.iter().any(|x| x["codec_type"] == "audio"), audio);
            let dur: f64 = v["format"]["duration"].as_str().unwrap().parse().unwrap();
            assert!((dur - 7.0).abs() < 0.1, "duration {dur}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
