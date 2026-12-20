//! Manual argument parsing (no `clap` in the dependency tree).

use std::path::PathBuf;

use crate::mpv::ScaleMode;

pub const USAGE: &str = "usage: hypr-mirage <file> [--scale fill|fit|stretch|center] \
[--output NAME]... [--no-pause] [--hwdec MODE] [--volume 0-100] [--speed 0.1-4] [--mpv-lib PATH]\n       \
hypr-mirage --print-fullscreen";

#[derive(Debug, PartialEq)]
pub enum Command {
    /// Print the per-monitor fullscreen map and exit (diagnostic).
    PrintFullscreen,
    Run(Args),
}

#[derive(Debug, PartialEq)]
pub struct Args {
    pub file: PathBuf,
    pub scale: ScaleMode,
    /// Empty = every monitor.
    pub outputs: Vec<String>,
    pub pause_on_fullscreen: bool,
    pub hwdec: Option<String>,
    /// 0 = muted (default: wallpapers are silent).
    pub volume: u8,
    pub speed: f64,
    pub mpv_lib: Option<PathBuf>,
}

pub fn parse(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut file = None;
    let mut scale = ScaleMode::Fill;
    let mut outputs = Vec::new();
    let mut pause_on_fullscreen = true;
    let mut hwdec = None;
    let mut volume = 0u8;
    let mut speed = 1.0f64;
    let mut mpv_lib = None;

    let mut it = args;
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().ok_or_else(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--print-fullscreen" => return Ok(Command::PrintFullscreen),
            "--no-pause" => pause_on_fullscreen = false,
            "--scale" => {
                let v = value("--scale")?;
                scale = ScaleMode::parse(&v).ok_or_else(|| format!("bad --scale: {v}"))?;
            }
            "--output" => outputs.push(value("--output")?),
            "--hwdec" => hwdec = Some(value("--hwdec")?),
            "--volume" => {
                let v = value("--volume")?;
                volume = v
                    .parse()
                    .ok()
                    .filter(|n| *n <= 100)
                    .ok_or_else(|| format!("bad --volume: {v}"))?;
            }
            "--speed" => {
                let v = value("--speed")?;
                speed = v
                    .parse()
                    .ok()
                    .filter(|n| (0.1..=4.0).contains(n))
                    .ok_or_else(|| format!("bad --speed: {v}"))?;
            }
            "--mpv-lib" => mpv_lib = Some(PathBuf::from(value("--mpv-lib")?)),
            s if s.starts_with("--") => return Err(format!("unknown option: {s}")),
            _ if file.is_none() => file = Some(PathBuf::from(arg)),
            _ => return Err("only one file is accepted".into()),
        }
    }

    let file = file.ok_or("missing <file>")?;
    if !file.exists() {
        return Err(format!("file not found: {}", file.display()));
    }
    Ok(Command::Run(Args {
        file,
        scale,
        outputs,
        pause_on_fullscreen,
        hwdec,
        volume,
        speed,
        mpv_lib,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Command, String> {
        parse(a.iter().map(|s| (*s).to_string()))
    }

    #[test]
    fn parses_flags() {
        // Cargo.toml always exists relative to the crate dir when running tests.
        let Ok(Command::Run(a)) = p(&[
            "Cargo.toml",
            "--scale",
            "fit",
            "--output",
            "DP-1",
            "--no-pause",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(a.scale, ScaleMode::Fit);
        assert_eq!(a.outputs, ["DP-1"]);
        assert!(!a.pause_on_fullscreen);
        assert_eq!((a.volume, a.speed), (0, 1.0));
    }

    #[test]
    fn parses_volume_and_speed() {
        let Ok(Command::Run(a)) = p(&["Cargo.toml", "--volume", "40", "--speed", "1.5"]) else {
            panic!("expected Run");
        };
        assert_eq!((a.volume, a.speed), (40, 1.5));
        assert!(p(&["Cargo.toml", "--volume", "101"]).is_err());
        assert!(p(&["Cargo.toml", "--speed", "9"]).is_err());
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
