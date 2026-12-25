//! What the window overview needs from Hyprland's command socket: where each window is,
//! the focus history (for the Alt+Tab order), and focusing or moving a window.
//!
//! A window of ext-foreign-toplevel-list carries Hyprland's stable id as its identifier;
//! `j/clients` lists the same id as `stableId`, together with the window's address that
//! the dispatchers take.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

/// A window as Hyprland's `j/clients` lists it (only what the overlay uses).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    pub address: String,
    pub workspace: String,
    /// Monitor name.
    pub monitor: Option<String>,
    /// 0 = focused now, 1 = before that, ...; `None` = never focused.
    pub recent: Option<u32>,
}

#[derive(Deserialize)]
struct RawClient {
    address: String,
    #[serde(default)]
    workspace: RawWorkspace,
    #[serde(default = "no_monitor")]
    monitor: i64,
    #[serde(rename = "focusHistoryID", default = "no_monitor")]
    focus_history: i64,
    #[serde(rename = "stableId", default)]
    stable_id: String,
}

#[derive(Deserialize, Default)]
struct RawWorkspace {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct RawMonitor {
    id: i64,
    name: String,
}

fn no_monitor() -> i64 {
    -1
}

/// Hyprland's command socket. `TOUCHVEIL_WORKSPACES_HYPRCTL` points it elsewhere (tests).
pub fn socket() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TOUCHVEIL_WORKSPACES_HYPRCTL") {
        return Some(PathBuf::from(p));
    }
    // The fake compositor of the tests has no command socket of its own.
    if std::env::var_os("TOUCHVEIL_WORKSPACES_DISPLAY").is_some() {
        return None;
    }
    Some(crate::hypr::socket_dir()?.join(".socket.sock"))
}

/// All windows by their stable id.
pub fn clients(sock: &PathBuf) -> Result<HashMap<String, Client>, String> {
    let monitors = crate::hypr::request(sock, "j/monitors").map_err(|e| e.to_string())?;
    let clients = crate::hypr::request(sock, "j/clients").map_err(|e| e.to_string())?;
    parse(&monitors, &clients)
}

fn parse(monitors: &str, clients: &str) -> Result<HashMap<String, Client>, String> {
    let monitors: Vec<RawMonitor> =
        serde_json::from_str(monitors).map_err(|e| format!("j/monitors: {e}"))?;
    let clients: Vec<RawClient> =
        serde_json::from_str(clients).map_err(|e| format!("j/clients: {e}"))?;
    Ok(clients
        .into_iter()
        .filter(|c| !c.stable_id.is_empty())
        .map(|c| {
            let monitor = monitors
                .iter()
                .find(|m| m.id == c.monitor)
                .map(|m| m.name.clone());
            let recent = u32::try_from(c.focus_history).ok();
            (
                c.stable_id,
                Client {
                    address: c.address,
                    workspace: c.workspace.name,
                    monitor,
                    recent,
                },
            )
        })
        .collect())
}

/// A window as "Edit config" looks for it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Window {
    pub address: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    /// As in [`Client`].
    #[serde(rename = "focusHistoryID", default, deserialize_with = "recent")]
    pub recent: Option<u32>,
}

fn recent<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(u32::try_from(i64::deserialize(d)?).ok())
}

/// All windows with their titles.
pub fn windows(sock: &PathBuf) -> Result<Vec<Window>, String> {
    let clients = crate::hypr::request(sock, "j/clients").map_err(|e| e.to_string())?;
    serde_json::from_str(&clients).map_err(|e| format!("j/clients: {e}"))
}

/// Focuses the window (Hyprland shows its workspace on its monitor), or moves it to the
/// active workspace of `monitor` and focuses it there.
pub fn focus(sock: &PathBuf, address: &str, monitor: Option<&str>) -> Result<(), String> {
    let window = crate::hypr::lua_string(&format!("address:{address}"));
    let (lua, legacy) = match monitor {
        None => (
            format!("dispatch hl.dsp.focus({{ window = {window} }})"),
            vec![format!("dispatch focuswindow address:{address}")],
        ),
        Some(m) => (
            format!(
                "dispatch hl.dsp.window.move({{ monitor = {}, window = {window} }})",
                crate::hypr::lua_string(m)
            ),
            // Before the Lua config: move the focused window, so focus it first.
            vec![
                format!("dispatch focuswindow address:{address}"),
                format!("dispatch movewindow mon:{m}"),
            ],
        ),
    };
    let reply = crate::hypr::request(sock, &lua).map_err(|e| e.to_string())?;
    if reply.trim().starts_with("ok") {
        return Ok(());
    }
    for cmd in legacy {
        let r = crate::hypr::request(sock, &cmd).map_err(|e| e.to_string())?;
        if !r.trim().starts_with("ok") {
            return Err(format!("{} / {}", reply.trim(), r.trim()));
        }
    }
    Ok(())
}

/// Starts a shell command through Hyprland, so that its rules apply. `workspace`: a
/// workspace rule for the app's first window (`3`, `name:chat`, `empty`).
pub fn exec(sock: &PathBuf, cmd: &str, workspace: Option<&str>) -> Result<(), String> {
    let (lua, legacy) = exec_requests(cmd, workspace);
    let reply = crate::hypr::request(sock, &lua).map_err(|e| e.to_string())?;
    if reply.trim().starts_with("ok") {
        return Ok(());
    }
    let r = crate::hypr::request(sock, &legacy).map_err(|e| e.to_string())?;
    if r.trim().starts_with("ok") {
        Ok(())
    } else {
        Err(format!("{} / {}", reply.trim(), r.trim()))
    }
}

/// The request for the Lua config, and the one for older Hyprland.
fn exec_requests(cmd: &str, workspace: Option<&str>) -> (String, String) {
    let c = crate::hypr::lua_string(cmd);
    match workspace {
        Some(w) => (
            format!(
                "dispatch hl.dsp.exec_cmd({c}, {{ workspace = {} }})",
                crate::hypr::lua_string(w)
            ),
            format!("dispatch exec [workspace {w}] {cmd}"),
        ),
        None => (
            format!("dispatch hl.dsp.exec_cmd({c})"),
            format!("dispatch exec {cmd}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn exec_requests() {
        let (lua, legacy) = super::exec_requests("foot -e \"htop\"", Some("name:chat"));
        assert_eq!(
            lua,
            r#"dispatch hl.dsp.exec_cmd("foot -e \"htop\"", { workspace = "name:chat" })"#
        );
        assert_eq!(
            legacy,
            r#"dispatch exec [workspace name:chat] foot -e "htop""#
        );
        let (lua, legacy) = super::exec_requests("kitty", None);
        assert_eq!(lua, r#"dispatch hl.dsp.exec_cmd("kitty")"#);
        assert_eq!(legacy, "dispatch exec kitty");
    }

    use super::*;

    #[test]
    fn parses_clients_and_monitors() {
        let monitors = r#"[{"id": 0, "name": "DP-1"}, {"id": 1, "name": "HDMI-A-1"}]"#;
        let clients = r#"[
            {"address": "0x5a", "workspace": {"id": 2, "name": "2"}, "monitor": 1,
             "focusHistoryID": 0, "stableId": "1f", "title": "x"},
            {"address": "0x5b", "workspace": {"id": -98, "name": "special:term"},
             "monitor": -1, "focusHistoryID": -1, "stableId": "20"},
            {"address": "0x5c", "monitor": 0}
        ]"#;
        let c = parse(monitors, clients).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(
            c["1f"],
            Client {
                address: "0x5a".into(),
                workspace: "2".into(),
                monitor: Some("HDMI-A-1".into()),
                recent: Some(0),
            }
        );
        assert_eq!(c["20"].monitor, None);
        assert_eq!(c["20"].recent, None);
        assert!(parse("[]", "{").is_err());
        let w: Vec<Window> = serde_json::from_str(clients).unwrap();
        assert_eq!((w[0].title.as_str(), w[0].recent), ("x", Some(0)));
        assert_eq!((w[1].title.as_str(), w[1].recent), ("", None));
    }
}
