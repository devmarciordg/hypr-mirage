//! Manual argument parsing (no `clap` in the dependency tree).

use std::path::PathBuf;

use crate::mpv::{Perf, ScaleMode};

pub const USAGE: &str = "usage: hypr-mirage <file> [--scale fill|fit|stretch|center] [--output NAME]... \
[--volume 0-100] [--speed 0.1-4] [<file2> [options]...]\n       \
       global: [--no-pause] [--hwdec MODE] [--perf low|balanced|high] [--fps-cap N] [--mpv-lib PATH]\n       \
hypr-mirage --print-fullscreen\n\
Each <file> starts a job; --scale, --output, --volume and --speed belong to the job before them.";

#[derive(Debug, PartialEq)]
pub enum Command {
    /// Print the per-monitor fullscreen map and exit (diagnostic).
    PrintFullscreen,
    Run(Args),
}

/// One video and the monitors it plays on.
#[derive(Debug, PartialEq)]
pub struct Job {
    pub file: PathBuf,
    /// Empty = every monitor no other job names.
    pub outputs: Vec<String>,
    pub scale: ScaleMode,
    /// 0 = muted (default: wallpapers are silent).
    pub volume: u8,
    pub speed: f64,
}

impl Job {
    fn new(file: PathBuf) -> Self {
        Self {
            file,
            outputs: Vec::new(),
            scale: ScaleMode::Fill,
            volume: 0,
            speed: 1.0,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Args {
    pub jobs: Vec<Job>,
    pub pause_on_fullscreen: bool,
    pub hwdec: Option<String>,
    pub perf: Perf,
    /// Explicit ceiling in presented frames per second; `Some(0)` removes the profile's own ceiling.
    pub fps_cap: Option<u32>,
    pub mpv_lib: Option<PathBuf>,
}

impl Args {
    /// The job a monitor plays: one that names it, else one without outputs.
    pub fn job_for(&self, monitor: &str) -> Option<usize> {
        self.jobs
            .iter()
            .position(|j| j.outputs.iter().any(|o| o == monitor))
            .or_else(|| self.jobs.iter().position(|j| j.outputs.is_empty()))
    }

    /// Minimum seconds between two presented frames, if capped.
    pub fn min_frame_interval(&self) -> Option<std::time::Duration> {
        let cap = match self.fps_cap {
            Some(0) => None,
            Some(n) => Some(n),
            None => self.perf.fps_cap(),
        }?;
        // 10% slack so a 30 fps source under a 30 fps cap is never thinned by timer jitter.
        Some(std::time::Duration::from_secs_f64(0.9 / f64::from(cap)))
    }
}

pub fn parse(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut jobs: Vec<Job> = Vec::new();
    let mut pause_on_fullscreen = true;
    let mut hwdec = None;
    let mut perf = Perf::default();
    let mut fps_cap = None;
    let mut mpv_lib = None;

    let mut it = args;
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--print-fullscreen" => return Ok(Command::PrintFullscreen),
            "--no-pause" => pause_on_fullscreen = false,
            "--hwdec" => hwdec = Some(value("--hwdec")?),
            "--perf" => {
                let v = value("--perf")?;
                perf = Perf::parse(&v).ok_or_else(|| format!("bad --perf: {v}"))?;
            }
            "--fps-cap" => {
                let v = value("--fps-cap")?;
                fps_cap = Some(
                    v.parse()
                        .ok()
                        .filter(|n| *n <= 240)
                        .ok_or_else(|| format!("bad --fps-cap: {v}"))?,
                );
            }
            "--mpv-lib" => mpv_lib = Some(PathBuf::from(value("--mpv-lib")?)),
            "--scale" | "--output" | "--volume" | "--speed" => {
                let v = value(&arg)?;
                let job = jobs
                    .last_mut()
                    .ok_or_else(|| format!("{arg} must come after a file"))?;
                match arg.as_str() {
                    "--scale" => {
                        job.scale =
                            ScaleMode::parse(&v).ok_or_else(|| format!("bad --scale: {v}"))?;
                    }
                    "--output" => job.outputs.push(v),
                    "--volume" => {
                        job.volume = v
                            .parse()
                            .ok()
                            .filter(|n| *n <= 100)
                            .ok_or_else(|| format!("bad --volume: {v}"))?;
                    }
                    _ => {
                        job.speed = v
                            .parse()
                            .ok()
                            .filter(|n| (0.1..=4.0).contains(n))
                            .ok_or_else(|| format!("bad --speed: {v}"))?;
                    }
                }
            }
            s if s.starts_with("--") => return Err(format!("unknown option: {s}")),
            _ => {
                let file = PathBuf::from(&arg);
                if !file.exists() {
                    return Err(format!("file not found: {arg}"));
                }
                jobs.push(Job::new(file));
            }
        }
    }

    if jobs.is_empty() {
        return Err("missing <file>".into());
    }
    Ok(Command::Run(Args {
        jobs,
        pause_on_fullscreen,
        hwdec,
        perf,
        fps_cap,
        mpv_lib,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Command, String> {
        parse(a.iter().map(|s| (*s).to_string()))
    }

    fn run(a: &[&str]) -> Args {
        let Ok(Command::Run(a)) = p(a) else {
            panic!("expected Run");
        };
        a
    }

    #[test]
    fn parses_flags() {
        // Cargo.toml always exists relative to the crate dir when running tests.
        let a = run(&[
            "Cargo.toml",
            "--scale",
            "fit",
            "--output",
            "DP-1",
            "--no-pause",
        ]);
        let j = &a.jobs[0];
        assert_eq!(j.scale, ScaleMode::Fit);
        assert_eq!(j.outputs, ["DP-1"]);
        assert!(!a.pause_on_fullscreen);
        assert_eq!((j.volume, j.speed), (0, 1.0));
    }

    #[test]
    fn parses_volume_and_speed() {
        let a = run(&["Cargo.toml", "--volume", "40", "--speed", "1.5"]);
        assert_eq!((a.jobs[0].volume, a.jobs[0].speed), (40, 1.5));
        assert!(p(&["Cargo.toml", "--volume", "101"]).is_err());
        assert!(p(&["Cargo.toml", "--speed", "9"]).is_err());
    }

    #[test]
    fn options_belong_to_the_job_before_them() {
        let a = run(&[
            "Cargo.toml",
            "--output",
            "DP-1",
            "--volume",
            "30",
            "src/main.rs",
            "--output",
            "HDMI-A-1",
            "--scale",
            "fit",
        ]);
        assert_eq!(a.jobs.len(), 2);
        assert_eq!(
            (a.jobs[0].volume, a.jobs[0].outputs.as_slice()),
            (30, &["DP-1".to_string()][..])
        );
        assert_eq!((a.jobs[1].scale, a.jobs[1].volume), (ScaleMode::Fit, 0));
        assert_eq!(a.job_for("DP-1"), Some(0));
        assert_eq!(a.job_for("HDMI-A-1"), Some(1));
        assert_eq!(a.job_for("eDP-1"), None);
        assert!(p(&["--volume", "5", "Cargo.toml"]).is_err());
    }

    #[test]
    fn a_job_without_outputs_takes_the_monitors_nobody_names() {
        let a = run(&["Cargo.toml", "src/main.rs", "--output", "DP-1"]);
        assert_eq!(a.job_for("DP-1"), Some(1));
        assert_eq!(a.job_for("HDMI-A-1"), Some(0));
    }

    #[test]
    fn perf_and_fps_cap() {
        let a = run(&["Cargo.toml"]);
        assert_eq!(a.min_frame_interval(), None);
        let a = run(&["Cargo.toml", "--perf", "low"]);
        assert!(a.min_frame_interval().is_some());
        let a = run(&["Cargo.toml", "--perf", "low", "--fps-cap", "0"]);
        assert_eq!(a.min_frame_interval(), None);
        let a = run(&["Cargo.toml", "--fps-cap", "60"]);
        assert!(a.min_frame_interval().is_some());
        assert!(p(&["Cargo.toml", "--perf", "ultra"]).is_err());
        assert!(p(&["Cargo.toml", "--fps-cap", "999"]).is_err());
    }

    #[test]
    fn rejects_bad_input() {
        assert!(p(&[]).is_err());
        assert!(p(&["Cargo.toml", "--scale", "nope"]).is_err());
        assert!(p(&["Cargo.toml", "--bogus"]).is_err());
        assert!(p(&["/definitely/missing.mp4"]).is_err());
        assert_eq!(p(&["--print-fullscreen"]), Ok(Command::PrintFullscreen));
    }
}
