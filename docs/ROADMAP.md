# Roadmap

Outcome of a four-seat review (engineering, UX, security/QA, product) of 0.1.0 plus the performance pass.
Items marked **done** shipped in the 0.2.0 work tree; the rest are ordered by value over effort.

## Done in this pass

- One worker process for every monitor (was one per distinct video, ~150-200 MB each).
- Performance profiles: `--perf low|balanced|high`, `--fps-cap N`, `--hwdec no`; Settings tab picks one by CPU, RAM, GPU vendor and battery.
- mpv `profile=fast` and `vd-lavc-threads` (not fatal when unavailable).
- Status updates no longer redraw the whole grid; the infinite blink animation is gone; `prefers-reduced-motion` respected.
- `kill` through `libc`, `workers.json` written only when the set of workers changes, one `worker.log`, stale thumbnails and old logs pruned.
- `settings.json` loads partially (a bad field no longer discards favourites and assignments); the page may only set whitelisted, clamped settings.
- Smaller binaries (host -35%, UI -10%), fewer crates, lighter dev profile; the editor writes 10 s GOPs and offers a Compact (H.265) preset.
- CI: dependency cache; OFL font licences ship in the tarball.

## 0.2.0 candidates (product)

1. `--apply <file> [--output X]` on the CLI (the backend already has it).
2. Playlist with timed rotation.
3. Pause on battery and on a maximised window (Settings toggles).
4. Autostart written by the UI, only after confirmation.
5. AUR package, `CHANGELOG.md`, release notes from the changelog.

Out for now: palette export (0.3.0), per-workspace wallpapers, Flatpak, Workshop/URL/HTML/shader wallpapers, audio-reactive, tray icon, scheduling.

## Robustness

1. Per-monitor errors must remove that monitor, not end the process (`App::fail` in `crates/host/src/app.rs`).
2. Read mpv events: a corrupt file exits with a distinct code instead of a black screen reported as "running".
3. Exit codes for media / setup / transient errors; on a transient one (compositor restart, EGL context lost after suspend) re-exec up to 3 times a minute.
4. Retire the old worker only after the new one reports ready (now a fixed 1.2 s overlap).
5. Record the process start time next to the PID in `workers.json`; reject adoption on mismatch.
6. `reload` must not block on `wait()`; re-read the output scale after a `hyprctl` change.
7. Replace the `"*"` sentinel by an enum.

## Security

1. Thumbnails: `file:` prefix, protocol whitelist, 10 s timeout, regular files only (a FIFO named `x.mp4` stalls the workers today).
2. Runtime dir: no `/tmp` fallback; create `0700`, check owner; write `settings.json`/`workers.json` as `0600`.
3. `open_folder`: canonicalise before comparing; `project.json` `file`: single normal component and `is_media`.
4. WebView: navigation handler allowing only `mirage://localhost/`, deny new windows, check the IPC origin.
5. Export dir creation race (`create_dir` after `create_dir_all`); absolute, regular-file check on `createProbe`; read timeout on the hotkey socket.
6. CI: pin actions and the Arch image by digest, build provenance attestation, `cargo deny`. README: verify checksum before extracting.
7. Licences: generate `THIRD-PARTY-LICENSES` with `cargo about`; document that a GPL libmpv build is a grey area with PolyForm; the logo is CC BY (use CC BY-NC if resale must be barred).

## UX

1. Accessible names, `aria-pressed`, a live region for toasts, tab and listbox roles, roving focus in the grid.
2. Focus ring on the selected card; contrast of borders (`--line2` is 1.6:1) and of a blue-tinted accent.
3. Fewer clicks to apply on one monitor; Enter on a card; stale target reset when a monitor disappears.
4. Empty library shows Add folder / Import; "loading" state before the first snapshot.
5. Editor: validate before enabling Export, show slider values, a "view in library" button when done.
6. Plural forms and consistent Display/Stop/Clear wording in en and pt-BR.
7. Narrow widths: smaller tabs, inspector as a bottom sheet, 2560 px centring.
8. Large libraries: overlay instead of per-image `filter`, `content-visibility`, build cards once and filter with `hidden`.

## Tests

Fuzz `parse_probe`, `parse_project`, `Store` deserialisation and `cli::parse`; property-test `build_args`; integration test for `--restore` with a fake `workers.json`.
