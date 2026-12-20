//! UI backend: settings, library scan, `hypr-mirage` worker supervision, JS snapshot.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::thumbs::{Previews, cache_dir, fnv};

const VIDEO_EXT: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "m4v", "wmv", "gif"];
const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp"];
const MAX_ITEMS: usize = 5000;

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("hypr-mirage")
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("hypr-mirage")
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("hypr-mirage")
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct WpPrefs {
    muted: bool,
    volume: Option<u8>,
    alignment: String,
    speed: f64,
}

impl Default for WpPrefs {
    fn default() -> Self {
        Self {
            muted: true,
            volume: None,
            alignment: "cover".into(),
            speed: 1.0,
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Store {
    /// camelCase keys, exactly what the JS reads as `snapshot.settings`.
    settings: Map<String, Value>,
    favorites: Vec<String>,
    imported: Vec<String>,
    /// monitor name (or `*` when Hyprland is unreachable) -> wallpaper path
    assign: BTreeMap<String, String>,
    wp: BTreeMap<String, WpPrefs>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct WorkerSpec {
    path: String,
    outputs: Vec<String>,
    args: Vec<String>,
}

struct Worker {
    pid: u32,
    child: Option<Child>,
    spec: WorkerSpec,
}

struct Item {
    key: String,
    title: String,
    path: String,
    media: PathBuf,
    mtime: u64,
}

pub enum Dialog {
    File,
    Folder,
}

pub struct Picked {
    pub target: String,
    pub path: Option<PathBuf>,
}

pub struct Backend {
    store: Store,
    library: Vec<Item>,
    roots: Vec<String>,
    previews: Previews,
    workers: Vec<Worker>,
    paused: bool,
    last_error: Option<String>,
    toast: Option<(String, String)>,
    host_bin: PathBuf,
}

fn default_settings() -> Map<String, Value> {
    let Value::Object(m) = json!({
        "muted": true, "masterVolume": 100, "pauseOnFullscreen": true,
        "extraLibraryDirs": [], "language": "auto",
        "performanceProfile": "auto", "fpsCap": 0, "hardwareDecode": true
    }) else {
        unreachable!("json! object literal")
    };
    m
}

/// The only settings the page may change, each with a value already inside its range.
fn clean_setting(key: &str, v: &Value) -> Option<Value> {
    match key {
        "muted" | "pauseOnFullscreen" | "hardwareDecode" => v.as_bool().map(Value::Bool),
        "masterVolume" => v.as_u64().map(|n| json!(n.min(100))),
        "fpsCap" => v.as_u64().map(|n| json!(n.min(240))),
        "performanceProfile" => v
            .as_str()
            .filter(|p| ["auto", "low", "balanced", "high"].contains(p))
            .map(|p| json!(p)),
        // Test hook: the page reports DOM measurements back through the settings file.
        "probe" if std::env::var_os("MIRAGE_UI_EVAL").is_some() => Some(v.clone()),
        _ => None,
    }
}

/// One worker, one log; drop logs of the old one-process-per-video layout and thumbnails
/// nobody asked for in a month (their cache key changes whenever the file does).
fn prune_cache(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name();
            let n = n.to_string_lossy();
            if n.starts_with("worker-") && n.ends_with(".log") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let month = std::time::Duration::from_secs(30 * 86_400);
    if let Ok(rd) = std::fs::read_dir(dir.join("thumbs")) {
        for e in rd.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > month);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn camel(s: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in s.chars() {
        if c == '_' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn str_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn is_media(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        VIDEO_EXT.contains(&e.as_str()) || IMAGE_EXT.contains(&e.as_str())
    })
}

fn mtime(p: &Path) -> u64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// True when argv[0] is the worker binary (not the UI, whose name starts the same way).
fn is_worker_cmdline(cmdline: &[u8]) -> bool {
    let argv0 = cmdline.split(|b| *b == 0).next().unwrap_or(&[]);
    Path::new(&*String::from_utf8_lossy(argv0))
        .file_name()
        .is_some_and(|n| n == "hypr-mirage")
}

fn proc_alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit_once(')')
                .map(|(_, rest)| rest.trim_start().starts_with(['R', 'S', 'D', 'T']))
        })
        .unwrap_or(false)
}

fn signal(pid: u32, sig: &str) {
    let sig = match sig {
        "STOP" => libc::SIGSTOP,
        "CONT" => libc::SIGCONT,
        "TERM" => libc::SIGTERM,
        _ => return,
    };
    // pid 0 or a negative value would signal a whole process group.
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pid <= 0 {
        return;
    }
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions.
    unsafe { libc::kill(pid, sig) };
}

/// What the machine can do, read from `/proc` and `/sys` (no external tools).
#[derive(Clone)]
struct Hardware {
    cores: usize,
    ram_mb: u64,
    gpu: String,
    /// "nvidia", "amd", "intel" or "unknown".
    vendor: &'static str,
    battery: bool,
}

impl Hardware {
    /// Profile for an unattended choice: weak or battery-powered machines get the cheap one.
    fn recommended(&self) -> &'static str {
        recommend(self.cores, self.ram_mb, self.vendor, self.battery)
    }
}

fn recommend(cores: usize, ram_mb: u64, vendor: &str, battery: bool) -> &'static str {
    if cores <= 4 || ram_mb < 7_500 || battery || vendor == "unknown" {
        "low"
    } else if cores >= 12 && ram_mb >= 15_000 && vendor != "intel" {
        "high"
    } else {
        "balanced"
    }
}

fn hardware() -> Hardware {
    static CACHE: std::sync::OnceLock<Hardware> = std::sync::OnceLock::new();
    CACHE.get_or_init(read_hardware).clone()
}

fn read_hardware() -> Hardware {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let ram_mb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.strip_prefix("MemTotal:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
        .map_or(0, |kb| kb / 1024);
    let mut vendor = "unknown";
    for card in ["card0", "card1", "card2"] {
        let v = std::fs::read_to_string(format!("/sys/class/drm/{card}/device/vendor"))
            .unwrap_or_default();
        vendor = match v.trim() {
            "0x10de" => "nvidia",
            "0x1002" => "amd",
            "0x8086" if vendor == "unknown" => "intel",
            _ => continue,
        };
        if vendor != "intel" {
            break;
        }
    }
    let gpu = std::fs::read_dir("/proc/driver/nvidia/gpus")
        .ok()
        .and_then(|mut d| d.next())
        .and_then(|e| std::fs::read_to_string(e.ok()?.path().join("information")).ok())
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("Model:").map(|m| m.trim().to_owned()))
        })
        .unwrap_or_else(|| vendor.to_owned());
    let battery = std::fs::read_dir("/sys/class/power_supply").is_ok_and(|d| {
        d.flatten().any(|e| {
            std::fs::read_to_string(e.path().join("type")).is_ok_and(|t| t.trim() == "Battery")
        })
    });
    Hardware {
        cores,
        ram_mb,
        gpu,
        vendor,
        battery,
    }
}

/// (name, width, height, x, y, scale percent) per Hyprland monitor.
type Mons = Vec<(String, u32, u32, i64, i64, u32)>;

/// Monitors from Hyprland.
fn monitors() -> Mons {
    // shortcut: 5 s cache avoids a `hyprctl` process per snapshot; layout changes show up within 5 s.
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Mons)>> =
        std::sync::Mutex::new(None);
    if let Ok(c) = CACHE.lock()
        && let Some((t, v)) = c.as_ref()
        && t.elapsed() < std::time::Duration::from_secs(5)
    {
        return v.clone();
    }
    let v = query_monitors();
    if !v.is_empty()
        && let Ok(mut c) = CACHE.lock()
    {
        *c = Some((std::time::Instant::now(), v.clone()));
    }
    v
}

fn query_monitors() -> Mons {
    let Ok(out) = Command::new("hyprctl").args(["-j", "monitors"]).output() else {
        return Vec::new();
    };
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some((
                m["name"].as_str()?.to_owned(),
                u32::try_from(m["width"].as_u64()?).ok()?,
                u32::try_from(m["height"].as_u64()?).ok()?,
                m["x"].as_i64().unwrap_or(0),
                m["y"].as_i64().unwrap_or(0),
                (m["scale"].as_f64().unwrap_or(1.0) * 100.0).round() as u32,
            ))
        })
        .collect()
}

impl Backend {
    pub fn load(previews: Previews) -> Self {
        let settings_path = config_dir().join("settings.json");
        let mut backed_up = false;
        let store: Store = match std::fs::read_to_string(&settings_path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
                // Keep the broken file: the next save would overwrite it with defaults.
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let bad = settings_path.with_extension(format!("json.bad-{stamp}"));
                tracing::warn!(%err, backup = %bad.display(), "settings.json is corrupt");
                let _ = std::fs::rename(&settings_path, bad);
                backed_up = true;
                Store::default()
            }),
            Err(_) => Store::default(),
        };
        let host_bin = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("hypr-mirage")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("hypr-mirage"));
        let mut b = Self {
            store,
            library: Vec::new(),
            roots: Vec::new(),
            previews,
            workers: Vec::new(),
            paused: false,
            last_error: None,
            toast: None,
            host_bin,
        };
        if backed_up {
            b.say("info", "settingsBackup");
        }
        b.refresh_library();
        b.adopt_workers();
        b
    }

    // ---- settings ---------------------------------------------------------------------

    fn settings(&self) -> Map<String, Value> {
        let mut m = default_settings();
        m.extend(self.store.settings.clone());
        m
    }

    fn set(&mut self, key: &str, v: Value) {
        self.store.settings.insert(key.to_owned(), v);
    }

    fn get_bool(&self, key: &str) -> bool {
        self.settings()
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    fn save(&self) {
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(s) = serde_json::to_string_pretty(&self.store) {
            let tmp = dir.join("settings.json.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(tmp, dir.join("settings.json"));
            }
        }
    }

    fn prefs(&self, path: &str) -> WpPrefs {
        self.store.wp.get(path).cloned().unwrap_or_default()
    }

    fn say(&mut self, kind: &str, msg: &str) {
        self.toast = Some((kind.to_owned(), msg.to_owned()));
    }

    // ---- library ----------------------------------------------------------------------

    pub fn refresh_library(&mut self) {
        let mut roots: Vec<PathBuf> = vec![data_dir().join("library")];
        let extra = self
            .settings()
            .get("extraLibraryDirs")
            .cloned()
            .unwrap_or(Value::Null);
        roots.extend(
            extra
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(PathBuf::from),
        );
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for r in &roots {
            scan(r, 0, &mut items, &mut seen);
        }
        for f in &self.store.imported {
            let p = PathBuf::from(f);
            if p.is_file() && seen.insert(p.clone()) {
                items.push(make_item(&p, f.clone(), p.clone(), None));
            }
        }
        items.sort_by_key(|i| i.title.to_lowercase());
        items.truncate(MAX_ITEMS);
        if let Ok(mut map) = self.previews.write() {
            *map = items
                .iter()
                .map(|i| (i.key.clone(), i.media.clone()))
                .collect();
        }
        self.roots = roots.iter().map(|r| r.display().to_string()).collect();
        self.library = items;
    }

    fn find(&self, path: &str) -> Option<&Item> {
        self.library.iter().find(|i| i.path == path)
    }

    fn item_json(&self, i: &Item) -> Value {
        let p = self.prefs(&i.path);
        json!({
            "key": i.key, "title": i.title, "path": i.path, "mtime": i.mtime,
            "thumb": format!("mirage://localhost/thumb/{}?v={}", i.key, i.mtime),
            "fav": self.store.favorites.contains(&i.path),
            "imported": self.store.imported.contains(&i.path),
            "muted": p.muted, "volume": p.volume, "alignment": p.alignment, "speed": p.speed
        })
    }

    // ---- workers ----------------------------------------------------------------------

    /// The CLI arguments of one job: a file and how it plays on `outputs`.
    fn job_args(&self, path: &str, outputs: &[String]) -> Option<Vec<String>> {
        let found;
        let item = if let Some(i) = self.find(path) {
            i
        } else {
            // Library not scanned yet (drive mounting at boot): use the file itself.
            let f = Path::new(path);
            if !(f.is_file() && is_media(f)) {
                return None;
            }
            found = make_item(f, path.to_owned(), f.to_path_buf(), None);
            &found
        };
        let p = self.prefs(path);
        let s = self.settings();
        let global_muted = s.get("muted").and_then(Value::as_bool).unwrap_or(true);
        let master = s.get("masterVolume").and_then(Value::as_u64).unwrap_or(100);
        let volume = if global_muted || p.muted {
            0
        } else {
            p.volume.map_or(master, u64::from)
        }
        .min(100);
        let scale = match p.alignment.as_str() {
            "contain" => "fit",
            "stretch" => "stretch",
            "center" => "center",
            _ => "fill",
        };
        let mut args = vec![
            item.media.display().to_string(),
            "--scale".into(),
            scale.into(),
            "--volume".into(),
            volume.to_string(),
            "--speed".into(),
            format!("{:.2}", p.speed.clamp(0.1, 4.0)),
        ];
        for o in outputs {
            args.push("--output".into());
            args.push(o.clone());
        }
        Some(args)
    }

    /// Flags that apply to the whole worker, from the Settings tab.
    fn global_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if !self.get_bool("pauseOnFullscreen") {
            args.push("--no-pause".into());
        }
        args.push("--perf".into());
        args.push(self.perf_profile().into());
        let cap = self
            .settings()
            .get("fpsCap")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if cap > 0 {
            args.push("--fps-cap".into());
            args.push(cap.min(240).to_string());
        }
        if !self
            .settings()
            .get("hardwareDecode")
            .and_then(Value::as_bool)
            .unwrap_or(true)
        {
            args.push("--hwdec".into());
            args.push("no".into());
        }
        args
    }

    /// The profile handed to the worker: the user's choice, or what the hardware suggests.
    fn perf_profile(&self) -> &'static str {
        match self
            .settings()
            .get("performanceProfile")
            .and_then(Value::as_str)
        {
            Some("low") => "low",
            Some("balanced") => "balanced",
            Some("high") => "high",
            _ => hardware().recommended(),
        }
    }

    /// One worker for every monitor: a job per distinct wallpaper, so one libmpv/GPU context serves them all.
    fn desired(&self) -> Vec<WorkerSpec> {
        let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (mon, path) in &self.store.assign {
            if mon == "*" {
                groups.entry(path).or_default();
            } else {
                groups.entry(path).or_default().push(mon.clone());
            }
        }
        let mut args = Vec::new();
        let mut outputs = Vec::new();
        let mut first = None;
        // A wallpaper without outputs plays on every monitor nobody names; keep it last so
        // named jobs are matched first by the worker.
        let mut ordered: Vec<(&str, Vec<String>)> = groups.into_iter().collect();
        ordered.sort_by_key(|(_, o)| o.is_empty());
        for (path, outs) in ordered {
            let Some(job) = self.job_args(path, &outs) else {
                continue;
            };
            first.get_or_insert_with(|| path.to_owned());
            outputs.extend(outs);
            args.extend(job);
        }
        let Some(path) = first else {
            return Vec::new();
        };
        args.extend(self.global_args());
        vec![WorkerSpec {
            path,
            outputs,
            args,
        }]
    }

    fn spawn(&mut self, spec: WorkerSpec) {
        let log_dir = cache_dir();
        let _ = std::fs::create_dir_all(&log_dir);
        prune_cache(&log_dir);
        let log = std::fs::File::create(log_dir.join("worker.log")).ok();
        let res = Command::new(&self.host_bin)
            .args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log.map_or_else(Stdio::null, Stdio::from))
            .spawn();
        match res {
            Ok(child) => self.workers.push(Worker {
                pid: child.id(),
                child: Some(child),
                spec,
            }),
            Err(err) => {
                self.last_error = Some(format!(
                    "could not start {}: {err}",
                    self.host_bin.display()
                ))
            }
        }
    }

    /// New workers first, old ones retired a second later: the new layer covers the old one, no blank gap.
    fn reconcile(&mut self) {
        if self.paused {
            for w in &self.workers {
                signal(w.pid, "CONT");
            }
            self.paused = false;
        }
        let want = self.desired();
        let (keep, retire): (Vec<Worker>, Vec<Worker>) = std::mem::take(&mut self.workers)
            .into_iter()
            .partition(|w| want.contains(&w.spec));
        self.workers = keep;
        for spec in want {
            if !self.workers.iter().any(|w| w.spec == spec) {
                self.last_error = None;
                self.spawn(spec);
            }
        }
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            for mut w in retire {
                signal(w.pid, "CONT");
                signal(w.pid, "TERM");
                if let Some(c) = w.child.as_mut() {
                    let _ = c.wait();
                }
            }
        });
        self.persist_workers();
    }

    fn persist_workers(&self) {
        let dir = runtime_dir();
        let _ = std::fs::create_dir_all(&dir);
        let list: Vec<Value> = self
            .workers
            .iter()
            .map(|w| json!({"pid": w.pid, "spec": w.spec}))
            .collect();
        let _ = std::fs::write(dir.join("workers.json"), Value::Array(list).to_string());
    }

    /// Re-attach to workers left running by a previous UI session.
    fn adopt_workers(&mut self) {
        let Ok(text) = std::fs::read_to_string(runtime_dir().join("workers.json")) else {
            return;
        };
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        for e in v.as_array().into_iter().flatten() {
            let (Some(pid), Ok(spec)) = (
                e["pid"].as_u64(),
                serde_json::from_value::<WorkerSpec>(e["spec"].clone()),
            ) else {
                continue;
            };
            let Ok(pid) = u32::try_from(pid) else {
                continue;
            };
            let ours =
                std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| is_worker_cmdline(&c));
            if ours && proc_alive(pid) {
                // A UI that died while paused left it stopped.
                signal(pid, "CONT");
                self.workers.push(Worker {
                    pid,
                    child: None,
                    spec,
                });
            }
        }
    }

    /// Returns true when something visible changed (worker died).
    pub fn poll(&mut self) -> bool {
        let before = self.workers.len();
        let mut errors = Vec::new();
        self.workers.retain_mut(|w| match w.child.as_mut() {
            Some(c) => match c.try_wait() {
                Ok(None) => true,
                Ok(Some(st)) => {
                    if !st.success() {
                        errors.push(format!(
                            "worker exited ({st}); see ~/.cache/hypr-mirage/worker.log"
                        ));
                    }
                    false
                }
                Err(_) => false,
            },
            None => proc_alive(w.pid),
        });
        if let Some(e) = errors.pop() {
            self.last_error = Some(e);
        }
        let changed = self.workers.len() != before;
        if changed {
            self.persist_workers();
        }
        changed
    }

    // ---- snapshot ---------------------------------------------------------------------

    pub fn status(&self) -> Value {
        let first = self.workers.first();
        let state = if self.workers.is_empty() {
            if self.last_error.is_some() {
                "error"
            } else {
                "stopped"
            }
        } else if self.paused {
            "paused"
        } else {
            "running"
        };
        let rss: u32 = self
            .workers
            .iter()
            .filter_map(|w| std::fs::read_to_string(format!("/proc/{}/status", w.pid)).ok())
            // RssAnon: the process's own memory; VmRSS also counts GPU driver and library mappings.
            .filter_map(|s| {
                s.lines().find_map(|l| {
                    l.strip_prefix("RssAnon:")?
                        .split_whitespace()
                        .next()?
                        .parse::<u32>()
                        .ok()
                })
            })
            .map(|kb| kb / 1024)
            .sum();
        let title = first
            .and_then(|w| self.find(&w.spec.path))
            .map(|i| i.title.clone());
        json!({
            "state": state, "activePath": first.map(|w| w.spec.path.clone()), "activeTitle": title,
            "workerCount": self.workers.len(), "pid": first.map(|w| w.pid),
            "memoryMb": if self.workers.is_empty() { Value::Null } else { json!(rss) },
            "paused": self.paused, "muted": self.get_bool("muted"), "lastError": self.last_error
        })
    }

    pub fn snapshot(&mut self) -> Value {
        let mons: Vec<Value> = monitors()
            .into_iter()
            .map(|(name, w, h, x, y, scale)| {
                let assigned = self.store.assign.get(&name).or_else(|| self.store.assign.get("*"));
                json!({"name": name, "x": x, "y": y, "width": w, "height": h, "scale": scale, "assigned": assigned})
            })
            .collect();
        let toast = self
            .toast
            .take()
            .map(|(k, m)| json!({"kind": k, "message": m}));
        json!({
            "library": self.library.iter().map(|i| self.item_json(i)).collect::<Vec<_>>(),
            "roots": self.roots, "monitors": mons, "settings": self.settings(),
            "status": self.status(), "configPath": config_dir().join("settings.json"),
            "version": env!("CARGO_PKG_VERSION"), "toast": toast,
            "hardware": { "cores": hardware().cores, "ramMb": hardware().ram_mb, "gpu": hardware().gpu,
                "vendor": hardware().vendor, "battery": hardware().battery, "recommended": hardware().recommended(),
                "active": self.perf_profile() }
        })
    }

    // ---- commands ---------------------------------------------------------------------

    /// Runs one IPC message. A returned `Dialog` must be shown by the caller (blocking, off-thread).
    pub fn handle(&mut self, body: &str) -> Option<(Dialog, String)> {
        let v: Value = serde_json::from_str(body).ok()?;
        let cmd = str_of(&v, "cmd")?.to_owned();
        let path = str_of(&v, "path").unwrap_or("").to_owned();
        match cmd.as_str() {
            "bootstrap" => {}
            "refresh" => self.refresh_library(),
            "apply" => self.apply(&path, str_of(&v, "monitor").unwrap_or("all")),
            "stop" => {
                self.store.assign.clear();
                self.save();
                self.reconcile();
            }
            "clear" => {
                if let Some(m) = str_of(&v, "monitor") {
                    if self.store.assign.remove(m).is_none() {
                        // the whole-screen entry (Hyprland unreachable) or a name that was never set
                        self.store.assign.remove("*");
                    }
                    self.save();
                    self.reconcile();
                }
            }
            "reload" => {
                let mut old = std::mem::take(&mut self.workers);
                self.paused = false;
                for w in &mut old {
                    // A stopped process never sees SIGTERM.
                    signal(w.pid, "CONT");
                    signal(w.pid, "TERM");
                    if let Some(c) = w.child.as_mut() {
                        let _ = c.wait();
                    }
                }
                self.reconcile();
            }
            "togglePause" => self.toggle_pause(),
            "toggleMute" => {
                let m = !self.get_bool("muted");
                self.set("muted", json!(m));
                self.save();
                self.reconcile();
            }
            "next" => self.next(),
            "toggleFavorite" => {
                if let Some(i) = self.store.favorites.iter().position(|p| *p == path) {
                    self.store.favorites.remove(i);
                } else {
                    self.store.favorites.push(path);
                }
                self.save();
            }
            "saveSettings" => {
                for (k, val) in v
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| *k != "cmd")
                {
                    let key = camel(k);
                    if let Some(clean) = clean_setting(&key, val) {
                        self.set(&key, clean);
                    }
                }
                self.save();
                self.reconcile();
            }
            "setPrefs" => {
                let p = WpPrefs {
                    muted: v["muted"].as_bool().unwrap_or(true),
                    volume: v["volume"]
                        .as_u64()
                        .and_then(|n| u8::try_from(n.min(100)).ok()),
                    alignment: str_of(&v, "alignment").unwrap_or("cover").to_owned(),
                    speed: v["speed"].as_f64().unwrap_or(1.0).clamp(0.25, 2.0),
                };
                self.store.wp.insert(path, p);
                self.save();
                self.reconcile();
            }
            "setLanguage" => {
                let l = str_of(&v, "language").unwrap_or("auto");
                if ["auto", "en", "pt-BR"].contains(&l) {
                    self.set("language", json!(l));
                    self.save();
                }
            }
            "createPick" => return Some((Dialog::File, "create".into())),
            "importFile" => return Some((Dialog::File, "file".into())),
            "addFolder" => return Some((Dialog::Folder, "extraDir".into())),
            "removeImported" => {
                self.store.imported.retain(|p| *p != path);
                self.save();
                self.refresh_library();
            }
            "openFolder" => {
                // Only folders the user can already see in the app, never an arbitrary path from the page.
                let known = self.find(&path).is_some()
                    || self.roots.iter().any(|r| Path::new(&path).starts_with(r));
                if let Ok(p) = Path::new(&path).canonicalize()
                    && known
                {
                    let dir = if p.is_dir() {
                        p
                    } else {
                        p.parent().map(Path::to_path_buf).unwrap_or_default()
                    };
                    xdg_open(&dir.display().to_string());
                }
            }
            "openLogs" => xdg_open(&cache_dir().display().to_string()),
            _ => self.say("info", "unknown"),
        }
        None
    }

    /// "pt" or "en": the `language` setting, or the locale when it is `auto`.
    pub fn language(&self) -> &'static str {
        match self.settings().get("language").and_then(Value::as_str) {
            Some("pt-BR" | "pt") => "pt",
            Some("en") => "en",
            _ => {
                let loc = ["LC_ALL", "LC_MESSAGES", "LANG"]
                    .iter()
                    .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
                    .unwrap_or_default();
                if loc.starts_with("pt") { "pt" } else { "en" }
            }
        }
    }

    pub fn picked(&mut self, p: Picked) {
        let Some(path) = p.path else { return };
        let s = path.display().to_string();
        match p.target.as_str() {
            "file" => {
                if !self.store.imported.contains(&s) {
                    self.store.imported.push(s);
                }
            }
            _ => {
                let mut dirs = self
                    .settings()
                    .get("extraLibraryDirs")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !dirs.iter().any(|d| d.as_str() == Some(&s)) {
                    dirs.push(json!(s));
                }
                self.set("extraLibraryDirs", Value::Array(dirs));
            }
        }
        self.save();
        self.refresh_library();
        self.say("ok", "libraryUpdated");
    }

    /// `monitor` is a connector name, or "all" for every connected monitor.
    fn apply(&mut self, path: &str, monitor: &str) {
        if self.find(path).is_none() {
            return self.say("error", "notFound");
        }
        if monitor == "all" {
            self.store.assign.clear();
            let names: Vec<String> = monitors().into_iter().map(|m| m.0).collect();
            if names.is_empty() {
                // Hyprland unreachable: one worker on every output.
                self.store.assign.insert("*".into(), path.to_owned());
            }
            for n in names {
                self.store.assign.insert(n, path.to_owned());
            }
        } else {
            self.store.assign.remove("*");
            self.store
                .assign
                .insert(monitor.to_owned(), path.to_owned());
        }
        self.save();
        self.reconcile();
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        // shortcut: SIGSTOP/SIGCONT freezes the whole worker (last frame stays); a control socket would pause only mpv.
        for w in &self.workers {
            signal(w.pid, if self.paused { "STOP" } else { "CONT" });
        }
    }

    fn next(&mut self) {
        if self.library.is_empty() {
            return;
        }
        let cur = self.workers.first().map(|w| w.spec.path.clone());
        let pool: Vec<&Item> = self.library.iter().collect();
        let idx = cur
            .and_then(|c| pool.iter().position(|i| i.path == c))
            .map_or(0, |i| i + 1);
        if let Some(n) = pool.get(idx % pool.len().max(1)).map(|i| i.path.clone()) {
            self.apply(&n, "all");
        }
    }

    /// `--restore`: relaunch the saved assignments (for the Hyprland autostart) and return.
    pub fn restore(&mut self) {
        self.reconcile();
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
}

fn xdg_open(target: &str) {
    let _ = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn make_item(shown: &Path, path: String, media: PathBuf, title: Option<String>) -> Item {
    let title = title
        .unwrap_or_else(|| {
            shown
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
        })
        .replace('<', "‹")
        .replace('>', "›")
        .replace('&', "＆")
        .replace('"', "”");
    Item {
        key: format!("wp_{:012x}", fnv(&path) & 0xffff_ffff_ffff),
        title,
        mtime: mtime(&media),
        path,
        media,
    }
}

/// Files with a video/image extension, plus folders holding a `project.json` with a `file` entry (what the editor writes).
fn scan(dir: &Path, depth: u8, out: &mut Vec<Item>, seen: &mut HashSet<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let project = dir.join("project.json");
    if let Ok(text) = std::fs::read_to_string(&project)
        && let Ok(v) = serde_json::from_str::<Value>(&text)
        && v["type"]
            .as_str()
            .is_some_and(|t| t.eq_ignore_ascii_case("video"))
        && let Some(file) = v["file"].as_str()
    {
        let media = dir.join(file);
        if media.is_file() && seen.insert(dir.to_path_buf()) {
            out.push(make_item(
                dir,
                dir.display().to_string(),
                media,
                v["title"].as_str().map(str::to_owned),
            ));
        }
        return;
    }
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 3 && out.len() < MAX_ITEMS {
                scan(&p, depth + 1, out, seen);
            }
        } else if is_media(&p) && seen.insert(p.clone()) {
            out.push(make_item(&p, p.display().to_string(), p.clone(), None));
        }
    }
}

pub fn pick(dialog: &Dialog) -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let kdialog: Vec<&str> = match dialog {
        Dialog::File => vec![
            "--getopenfilename",
            &home,
            "Wallpapers (*.mp4 *.mkv *.webm *.mov *.avi *.m4v *.gif *.png *.jpg *.jpeg *.webp)",
        ],
        Dialog::Folder => vec!["--getexistingdirectory", &home],
    };
    let zenity: Vec<&str> = match dialog {
        Dialog::File => vec!["--file-selection"],
        Dialog::Folder => vec!["--file-selection", "--directory"],
    };
    for (bin, args) in [("kdialog", kdialog), ("zenity", zenity)] {
        if let Ok(out) = Command::new(bin).args(args).output()
            && out.status.success()
        {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            return (!s.is_empty()).then(|| PathBuf::from(s));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_cmdline_is_strict() {
        assert!(is_worker_cmdline(
            b"/x/target/release/hypr-mirage /a/b.mp4 "
        ));
        assert!(is_worker_cmdline(b"hypr-mirage "));
        assert!(!is_worker_cmdline(b"/x/release/hypr-mirage-ui --restore "));
        assert!(!is_worker_cmdline(b"vim /home/me/hypr-mirage/a.rs "));
    }

    #[test]
    fn titles_cannot_carry_markup() {
        let it = make_item(
            Path::new("/m/<img src=x onerror=alert(1)>.mp4"),
            "/m/a".into(),
            PathBuf::from("/m/a"),
            None,
        );
        assert!(!it.title.contains('<') && !it.title.contains('>'));
    }

    #[test]
    fn display_prefs_persist_and_camel_settings() {
        let tmp = std::env::temp_dir().join(format!("mirage-ui-test-{}", std::process::id()));
        let lib = tmp.join("data/hypr-mirage/library");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("a.mp4"), b"x").unwrap();
        std::fs::write(lib.join("b.mp4"), b"x").unwrap();
        // SAFETY: single test in this crate touching the environment, set before any thread reads it.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", tmp.join("config"));
            std::env::set_var("XDG_DATA_HOME", tmp.join("data"));
            std::env::set_var("XDG_RUNTIME_DIR", tmp.join("run"));
        }
        let mut b = Backend::load(Previews::default());
        assert_eq!(b.library.len(), 2);
        let path = b.library[0].path.clone();
        let other = b.library[1].path.clone();

        let msg = json!({"cmd": "setPrefs", "path": path, "muted": false, "volume": 40, "alignment": "contain", "speed": 1.75});
        assert!(b.handle(&msg.to_string()).is_none());
        let p = b.prefs(&path);
        assert_eq!(
            (p.alignment.as_str(), p.speed, p.volume),
            ("contain", 1.75, Some(40))
        );

        let msg = json!({"cmd": "saveSettings", "master_volume": 42, "pause_on_fullscreen": false});
        b.handle(&msg.to_string());
        let s = b.settings();
        assert_eq!(s["masterVolume"], 42);
        assert_eq!(s["pauseOnFullscreen"], false);
        assert_eq!(camel("pause_on_fullscreen"), "pauseOnFullscreen");
        // Two monitors, two different wallpapers: still ONE worker process, one job each.
        b.store.assign.insert("DP-1".into(), path.clone());
        b.store.assign.insert("HDMI-A-1".into(), other.clone());
        let want = b.desired();
        assert_eq!(want.len(), 1);
        let a = &want[0].args;
        assert_eq!(a.iter().filter(|x| *x == "--output").count(), 2);
        assert!(a.windows(2).any(|w| w == ["--perf", b.perf_profile()]));
        // Same wallpaper on both: one job with two outputs.
        b.store.assign.insert("HDMI-A-1".into(), path.clone());
        assert_eq!(
            b.desired()[0]
                .args
                .iter()
                .filter(|x| x.ends_with("a.mp4"))
                .count(),
            1
        );
        // A volume outside 0..=100 in settings never reaches the worker's argument parser.
        let msg = json!({"cmd": "saveSettings", "master_volume": 300, "muted": false});
        b.handle(&msg.to_string());
        let v = b.desired()[0].args.clone();
        let i = v.iter().position(|x| x == "--volume").unwrap();
        assert!(v[i + 1].parse::<u8>().unwrap() <= 100);
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn hardware_decides_the_profile() {
        assert_eq!(recommend(4, 16_000, "nvidia", false), "low");
        assert_eq!(recommend(16, 32_000, "nvidia", true), "low");
        assert_eq!(recommend(8, 6_000, "amd", false), "low");
        assert_eq!(recommend(8, 16_000, "intel", false), "balanced");
        assert_eq!(recommend(8, 16_000, "unknown", false), "low");
        assert_eq!(recommend(12, 16_000, "nvidia", false), "high");
        assert_eq!(recommend(12, 32_000, "intel", false), "balanced");
    }

    #[test]
    fn settings_from_the_page_are_whitelisted_and_clamped() {
        assert_eq!(clean_setting("masterVolume", &json!(900)), Some(json!(100)));
        assert_eq!(clean_setting("fpsCap", &json!(9999)), Some(json!(240)));
        assert_eq!(clean_setting("performanceProfile", &json!("turbo")), None);
        assert_eq!(
            clean_setting("performanceProfile", &json!("low")),
            Some(json!("low"))
        );
        assert_eq!(clean_setting("extraLibraryDirs", &json!(["/"])), None);
        assert_eq!(clean_setting("muted", &json!("yes")), None);
    }

    #[test]
    fn a_partial_state_file_keeps_what_it_can() {
        let s: Store =
            serde_json::from_str(r#"{"favorites":["x"],"wp":{"a":{"speed":2.0}}}"#).unwrap();
        assert_eq!(s.favorites, ["x"]);
        assert_eq!(s.wp["a"].speed, 2.0);
        assert!(s.wp["a"].muted);
    }
}
