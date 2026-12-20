//! Linux (Wayland/Hyprland) wallpaper host: video via libmpv render API on wlr-layer-shell.

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod cli;
#[cfg(target_os = "linux")]
mod egl;
#[cfg(target_os = "linux")]
mod hyprland;
mod mpv;
#[cfg(target_os = "linux")]
mod mpv_render;

/// `RUST_LOG=debug` (or `hypr_mirage=debug`): the most verbose level named wins; default `info`.
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    tracing_subscriber::fmt().with_max_level(log_level()).init();

    match cli::parse(std::env::args().skip(1)) {
        Ok(cli::Command::PrintFullscreen) => {
            let Some(dir) = hyprland::socket_dir() else {
                eprintln!("not running under Hyprland");
                return ExitCode::FAILURE;
            };
            match hyprland::current(&dir) {
                Ok(map) => {
                    let mut names: Vec<_> = map.iter().collect();
                    names.sort();
                    for (name, fs) in names {
                        println!("{name} {fs}");
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("hyprland query failed: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Ok(cli::Command::Run(args)) => match app::run(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("{err}\n{}", cli::USAGE);
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("hypr-mirage only runs on Linux");
}
