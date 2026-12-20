//! Hyprland IPC: fullscreen state per monitor (queried on socket1, pushed via socket2 events).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use smithay_client_toolkit::reexports::calloop::channel::Sender;

pub type FullscreenMap = HashMap<String, bool>;

/// `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE`; `None` outside Hyprland.
pub fn socket_dir() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    Some(PathBuf::from(runtime).join("hypr").join(sig))
}

/// Sends `cmd` (e.g. `j/monitors`) on the command socket and reads the reply to EOF.
pub fn request(dir: &Path, cmd: &str) -> std::io::Result<String> {
    let mut s = UnixStream::connect(dir.join(".socket.sock"))?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.write_all(cmd.as_bytes())?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    Ok(out)
}

/// Monitor name -> has a fullscreen window on its active (or active special) workspace.
pub fn fullscreen_by_monitor(monitors_json: &str, workspaces_json: &str) -> FullscreenMap {
    let monitors: Value = serde_json::from_str(monitors_json).unwrap_or(Value::Null);
    let workspaces: Value = serde_json::from_str(workspaces_json).unwrap_or(Value::Null);
    let fs_ids: Vec<i64> = workspaces
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["hasfullscreen"].as_bool() == Some(true))
        .filter_map(|w| w["id"].as_i64())
        .collect();

    monitors
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m["name"].as_str()?.to_owned();
            let active = m["activeWorkspace"]["id"].as_i64();
            let special = m["specialWorkspace"]["id"].as_i64().filter(|id| *id != 0);
            let fs = [active, special]
                .into_iter()
                .flatten()
                .any(|id| fs_ids.contains(&id));
            Some((name, fs))
        })
        .collect()
}

/// Queries both sockets and builds the current map.
pub fn current(dir: &Path) -> std::io::Result<FullscreenMap> {
    let monitors = request(dir, "j/monitors")?;
    let workspaces = request(dir, "j/workspaces")?;
    Ok(fullscreen_by_monitor(&monitors, &workspaces))
}

const WATCHED: &[&str] = &[
    "fullscreen",
    "workspace",
    "workspacev2",
    "focusedmon",
    "activespecial",
    "openwindow",
    "closewindow",
    "movewindow",
    "movewindowv2",
    "monitoradded",
    "monitorremoved",
];

/// Thread: sends the initial map, then a new one whenever it changes. Reconnects every second.
pub fn spawn_watcher(dir: PathBuf, tx: Sender<FullscreenMap>) {
    std::thread::spawn(move || {
        let mut last: Option<FullscreenMap> = None;
        loop {
            let push = |last: &mut Option<FullscreenMap>| -> bool {
                match current(&dir) {
                    Ok(map) if last.as_ref() != Some(&map) => {
                        *last = Some(map.clone());
                        tx.send(map).is_ok()
                    }
                    Ok(_) => true,
                    Err(err) => {
                        tracing::warn!(%err, "hyprland query failed");
                        true
                    }
                }
            };
            match UnixStream::connect(dir.join(".socket2.sock")) {
                Ok(stream) => {
                    if !push(&mut last) {
                        return;
                    }
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let event = line.split(">>").next().unwrap_or("");
                        if WATCHED.contains(&event) && !push(&mut last) {
                            return;
                        }
                    }
                }
                Err(err) => tracing::warn!(%err, "hyprland event socket unavailable"),
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITORS: &str = r#"[
      {"name":"DP-1","activeWorkspace":{"id":1,"name":"1"},"specialWorkspace":{"id":0,"name":""}},
      {"name":"HDMI-A-1","activeWorkspace":{"id":4,"name":"4"},"specialWorkspace":{"id":-98,"name":"special:m"}}
    ]"#;

    #[test]
    fn active_workspace_fullscreen() {
        let ws = r#"[{"id":1,"hasfullscreen":true},{"id":4,"hasfullscreen":false}]"#;
        let m = fullscreen_by_monitor(MONITORS, ws);
        assert!(m["DP-1"]);
        assert!(!m["HDMI-A-1"]);
    }

    #[test]
    fn special_workspace_fullscreen() {
        let ws = r#"[{"id":1,"hasfullscreen":false},{"id":-98,"hasfullscreen":true}]"#;
        let m = fullscreen_by_monitor(MONITORS, ws);
        assert!(!m["DP-1"]);
        assert!(m["HDMI-A-1"]);
    }

    #[test]
    fn garbage_json_is_empty() {
        assert!(fullscreen_by_monitor("nope", "[]").is_empty());
    }
}
