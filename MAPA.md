# Map

- `crates/host` (`hypr-mirage-host`, binary `hypr-mirage`): wallpaper worker.
  - `cli.rs` flags · `app.rs` layer-shell surfaces, event loop, pause/volume/stats · `egl.rs` EGL/GLES context per surface · `mpv.rs` dlopen of libmpv, player options · `mpv_render.rs` mpv OpenGL render context · `hyprland.rs` IPC (monitors, fullscreen state).
- `crates/ui` (`hypr-mirage-ui`): manager window (tao + wry/WebKitGTK).
  - `main.rs` window, IPC from the page, hotkey socket, `--restore` · `backend.rs` library, settings, worker supervision (spawn, adopt, pause, retire) · `creator.rs` ffprobe/ffmpeg editor jobs · `thumbs.rs` `mirage://` protocol, CSP, thumbnails.
  - `web/` front-end: `index.html`, `style.css`, `app.js`, `i18n.js` (en, pt-BR), `logo.svg`.
- Page ↔ backend: page calls `window.ipc.postMessage({cmd, ...})`; backend calls `window.__mirageState`, `__mirageStatus`, `__mirageCreate`.
- Test hooks: `MIRAGE_UI_EVAL=<js>`, `MIRAGE_UI_SIZE=WxH`.
- Checks: `cargo fmt && cargo clippy --release --tests -- -D warnings && cargo test`; real editor export: `cargo test -p hypr-mirage-ui -- --ignored real_export`.
- Every `unsafe` needs a `// SAFETY:` comment (lint is deny).
