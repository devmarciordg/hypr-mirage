<p align="center"><picture><source media="(prefers-color-scheme: light)" srcset="docs/logo-light.svg"><img src="docs/logo-dark.svg" alt="hypr-mirage" height="72"></picture></p>

# hypr-mirage

Video wallpapers for Hyprland. The video plays behind your windows, on the Wayland background layer, one surface per monitor, decoded on the GPU through mpv.

> Not affiliated with the Hyprland project.

## What is in it

- `hypr-mirage` — the wallpaper worker. Draws a video on every monitor (or only the ones you name), pauses a monitor while a window is fullscreen on it.
- `hypr-mirage-ui` — the manager window: library, per-monitor assignment, sound, alignment and speed, a video editor that cuts and loops a clip into a wallpaper, English and Brazilian Portuguese.

## Install

Download `hypr-mirage-vX.Y.Z-x86_64-linux.tar.gz` from the [releases page](https://github.com/devmarciordg/hypr-mirage/releases), unpack it and run:

```sh
sh packaging/install.sh
```

It installs into `~/.local` (binaries, desktop entry, icons). At run time you need `mpv` (it provides `libmpv`), `ffmpeg` and `ffprobe` (editor), `webkit2gtk-4.1` and Hyprland:

```sh
sudo pacman -S mpv ffmpeg webkit2gtk-4.1 gtk3
```

Build from source (Rust toolchain, `base-devel`, `webkit2gtk-4.1`, `gtk3`, `wayland`, `libxkbcommon`, `mesa`):

```sh
cargo build --release
sh packaging/install.sh
```

## Use

```sh
hypr-mirage video.mp4                       # all monitors
hypr-mirage video.mp4 --output DP-1 --scale fit --volume 30 --speed 0.8
hypr-mirage-ui                              # manager window
```

Worker flags: `--scale fill|fit|stretch|center`, `--output NAME` (repeatable), `--no-pause`, `--hwdec MODE`, `--volume 0-100`, `--speed 0.1-4`, `--mpv-lib PATH`, `--print-fullscreen`. Debug log: `RUST_LOG=hypr_mirage=debug`.

Manager commands for key binds (they talk to the open window, or act directly when it is closed): `--next`, `--toggle-pause`, `--toggle-mute`, `--stop`; `--restore` relaunches the saved wallpaper and exits.

## Hyprland config

```ini
exec-once = hypr-mirage-ui --restore
windowrule = float, class:hypr-mirage-ui
bind = SUPER, F9, exec, hypr-mirage-ui --next
bind = SUPER, F10, exec, hypr-mirage-ui --toggle-pause
```

## Where things live

Config `~/.config/hypr-mirage/settings.json`, library `~/.local/share/hypr-mirage/library/` (a folder per wallpaper with `video.mp4` and `project.json`, or loose video files), logs and thumbnails `~/.cache/hypr-mirage/`.

## Licence

Code: [PolyForm Noncommercial 1.0.0](LICENSE). You can use it, read it and change it for personal and other noncommercial purposes. You cannot sell it or use it commercially.

Logo and icons: [CC BY 4.0](LOGO-LICENSE.md). Using them requires credit to the author, the exact line is in that file.

Embedded fonts and other third-party material: [THIRD-PARTY.md](THIRD-PARTY.md).
