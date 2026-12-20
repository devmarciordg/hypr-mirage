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

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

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
