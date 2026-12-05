//! Agents in the open window: TextureCraft's side of the ArtCraft Launcher's switch.
//!
//! While the launcher's *Settings › AI agents* switch names TextureCraft (behind the suite's
//! `AI-MCP` flag), the desktop app serves agents on loopback and publishes where in its settings
//! folder (`craft_automation::agents::AgentLink`, in `texturecraft-ui-egui`). Plain
//! `texturecraft-cli mcp` reads that file before every tool call ([`crate::live`], over the shared
//! `craft_control::agents::Live`), so an MCP client's configuration holds no port and no token, and
//! the app may start, quit or move to another port while the client stays connected. Adding
//! TextureCraft to MCP clients is the launcher's job (one entry for every Craft app); TextureCraft
//! writes no client configuration.
//!
//! What is TextureCraft's here: its launcher id, its settings folder as the CLI finds it
//! ([`settings_dir`]), its agent settings file ([`SETTINGS_FILE`], which Edit › Settings › AI Agents
//! writes and the CLI reads), the folders an agent session is held to ([`workspace`]) and the
//! `agent_folders` answer ([`folders_answer`]).

use std::io::Read;
use std::path::{Path, PathBuf};

use craft_control::agents::{self as shared, AgentFolders, AgentSettings};
pub use craft_control::agents::{WhenAppClosed, mcp_flag};
use serde_json::{Value, json};

use crate::{AuthorizedWorkspace, AutomationError};

/// The id the ArtCraft Launcher's app list names TextureCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "texturecraft";
/// The app's name in messages and its default agent folder (`Documents/ArtCraft/Agents/TextureCraft`).
pub const APP_NAME: &str = "TextureCraft";
/// The desktop app's file name beside the CLI (without `.exe`).
pub const APP_EXE: &str = "texturecraft";
/// The agent settings in the settings folder: `{"controlPort", "readRoot", "writeRoot",
/// "whenAppClosed", "allowAgentControl"}` (`craft_control::agents::AgentSettings`). The app writes it
/// when they change, so `texturecraft-cli mcp` reads the current choice before every tool call.
pub const SETTINGS_FILE: &str = "agents.json";
/// The control method the `agent_folders` tool calls in the window.
pub const FOLDERS_METHOD: &str = "agent.folders";
/// The settings folder a Stable package wrapper sets (the desktop app reads the same variable).
pub const DATA_DIR_ENV: &str = "TEXTURECRAFT_DATA_DIR";
/// Scripted runs: the app keeps no settings, so it takes no agents and the CLI finds no window.
pub const NO_PREFS_ENV: &str = "TEXTURECRAFT_NO_PREFS";

/// The largest settings file read; the settings are a few short strings.
const MAX_SETTINGS_FILE: u64 = 64 * 1024;

/// The desktop app's settings folder, where it publishes its agent connection: `None` for a
/// scripted run ([`NO_PREFS_ENV`]), else a non-empty [`DATA_DIR_ENV`], else the folder eframe keeps
/// TextureCraft's settings in ([`stable_settings_dir`]). A Nightly profile takes no agents, so its
/// folder is never looked for.
pub fn settings_dir() -> Option<PathBuf> {
    if std::env::var_os(NO_PREFS_ENV).is_some() {
        return None;
    }
    std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()).map(PathBuf::from).or_else(stable_settings_dir)
}

/// The folder eframe's `storage_dir("TextureCraft")` names, found without eframe: the roaming
/// application data folder's `TextureCraft\data` on Windows, `Library/Application Support/TextureCraft`
/// on macOS and the XDG data folder's `texturecraft` elsewhere.
pub fn stable_settings_dir() -> Option<PathBuf> {
    let data = dirs::data_dir()?;
    Some(if cfg!(windows) {
        data.join(APP_NAME).join("data")
    } else if cfg!(target_os = "macos") {
        data.join(APP_NAME)
    } else {
        data.join(APP_NAME.to_lowercase())
    })
}

/// The agent settings saved in `dir`; the defaults when nothing is saved or the file can't be
/// read, so neither the app nor the CLI fails over them. One bad value resets only itself.
pub fn read_settings(dir: &Path) -> AgentSettings {
    let text = (|| {
        let file = std::fs::File::open(dir.join(SETTINGS_FILE)).ok()?;
        let mut text = String::new();
        file.take(MAX_SETTINGS_FILE + 1).read_to_string(&mut text).ok()?;
        (text.len() as u64 <= MAX_SETTINGS_FILE).then_some(text)
    })();
    let Some(Value::Object(saved)) = text.and_then(|text| serde_json::from_str::<Value>(&text).ok()) else { return AgentSettings::default() };
    let mut settings = AgentSettings::default();
    for (key, value) in saved {
        let mut one = serde_json::to_value(&settings).unwrap_or_default();
        if let Some(o) = one.as_object_mut()
            && o.contains_key(&key)
        {
            o.insert(key, value);
            if let Ok(next) = serde_json::from_value(one) {
                settings = next;
            }
        }
    }
    settings
}

/// Saves `settings` in `dir` (created when missing), replacing the file in one step so a
/// `texturecraft-cli mcp` reading it at the same time sees the old or the new settings, never half.
pub fn write_settings(dir: &Path, settings: &AgentSettings) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join(SETTINGS_FILE);
    let tmp = dir.join(format!(".{SETTINGS_FILE}.{}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, &text).and_then(|()| std::fs::rename(&tmp, &file));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", file.display()));
    }
    Ok(())
}

/// Whether the person lets agents use TextureCraft now: with the suite's `AI-MCP` flag, the
/// launcher's switch. TextureCraft had no agent consent of its own before the switch, so without
/// the flag agents get a session without a window, as `mcp` always gave them.
pub fn allowed_now() -> bool {
    shared::agents_allowed(shared::mcp_flag(), shared::launcher_allows(LAUNCHER_APP_ID), false)
}

/// The file access of an agent session with these folders: paths relative to the read folder
/// (the write folder when there is no read folder, so an agent reopens what it saved) and to the
/// write folder. No folder grants nothing. Nothing may be read or written in the settings folder
/// `settings` (the agent settings there choose these folders, and the window's agent token is
/// there), even when a folder holds it.
pub fn workspace(folders: &AgentFolders, settings: Option<&Path>) -> Result<AuthorizedWorkspace, AutomationError> {
    let read = folders.read.as_deref().or(folders.write.as_deref());
    let workspace = AuthorizedWorkspace::new(read, folders.write.as_deref())?;
    Ok(match settings {
        Some(dir) => workspace.denying_access_in(dir),
        None => workspace,
    })
}

/// The `agent_folders` answer for a session held to `workspace`'s folders: `read_folder` and
/// `write_folder` (each a path or `null`), and that TextureCraft holds agents to them.
pub fn folders_answer(workspace: &AuthorizedWorkspace) -> Value {
    let mut folders = AgentFolders::default();
    folders.read = workspace.read_folder().map(Path::to_path_buf);
    folders.write = workspace.write_folder().map(Path::to_path_buf);
    let mut answer = shared::folders_answer(&folders);
    answer["confined"] = json!(true);
    answer["paths"] = json!("File tools take forward-slash paths relative to these folders, such as `meshes/crate.glb`.");
    answer
}

/// Starts the desktop app beside the CLI at `cli` (`texturecraft-cli` and `texturecraft` ship
/// together); `None` when this install has none.
pub fn launcher(cli: &Path) -> Option<shared::LaunchFn> {
    shared::launcher(cli, APP_EXE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tc-agents-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What the app saves the CLI reads back; a damaged value resets only itself, a damaged file
    /// gives the defaults instead of an error.
    #[test]
    fn settings_round_trip_and_damage_resets_only_itself() {
        let dir = folder("settings");
        let mut mine = AgentSettings::default();
        mine.read_root = "/in".into();
        mine.when_app_closed = WhenAppClosed::Error;
        write_settings(&dir, &mine).unwrap();
        assert_eq!(read_settings(&dir), mine);

        std::fs::write(dir.join(SETTINGS_FILE), r#"{"readRoot": "/in", "whenAppClosed": "sometimes", "controlPort": 7}"#).unwrap();
        let read = read_settings(&dir);
        assert_eq!((read.read_root.as_str(), read.control_port), ("/in", 7));
        assert_ne!(read.when_app_closed, WhenAppClosed::Error, "an unknown choice falls back to the default");

        std::fs::write(dir.join(SETTINGS_FILE), "not json").unwrap();
        assert_eq!(read_settings(&dir), AgentSettings::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An agent writes only in its write folder, never in the settings folder that names its
    /// folders, even when the person chose a write folder that holds the settings folder.
    #[test]
    fn the_settings_folder_stays_out_of_reach() {
        let base = folder("guard");
        let settings = base.join("settings");
        std::fs::create_dir_all(&settings).unwrap();
        let mut folders = AgentFolders::default();
        folders.write = Some(base.clone());
        let ws = workspace(&folders, Some(&settings)).unwrap();
        ws.write("made.txt", b"x").unwrap();
        assert!(ws.write(&format!("settings/{SETTINGS_FILE}"), b"{}").is_err(), "an agent rewrote its own folders");
        assert!(ws.create_dir_all("settings/sub").is_err());
        assert!(!settings.join(SETTINGS_FILE).exists());
        // Nor read there: the window's agent token is in the settings folder.
        std::fs::write(settings.join("agent-control.token"), b"secret").unwrap();
        assert!(ws.read("settings/agent-control.token").unwrap_err().to_string().contains("settings folder"));
        // Another letter case names the same folder where the volume ignores case; it must not
        // reach the settings folder either way (on Linux it names a folder that doesn't exist).
        let _ = ws.write(&format!("SETTINGS/{SETTINGS_FILE}"), b"{}");
        let _ = ws.read("SETTINGS/agent-control.token").map(|bytes| assert_ne!(bytes, b"secret"));
        assert!(!settings.join(SETTINGS_FILE).exists(), "a differently cased path wrote into the settings folder");
        // A link in the settings folder that points elsewhere is still an entry of the settings
        // folder: a write would replace the link itself.
        #[cfg(unix)]
        {
            std::fs::write(base.join("elsewhere.txt"), b"x").unwrap();
            std::os::unix::fs::symlink(base.join("elsewhere.txt"), settings.join("linked.json")).unwrap();
            assert!(ws.write("settings/linked.json", b"{}").is_err(), "a link in the settings folder was replaced");
            assert!(std::fs::symlink_metadata(settings.join("linked.json")).unwrap().file_type().is_symlink());
        }
        // With no read folder, the write folder is read: an agent reopens what it saved.
        assert_eq!(ws.read("made.txt").unwrap(), b"x");
        let answer = folders_answer(&ws);
        assert_eq!(answer["read_folder"], answer["write_folder"]);
        assert_eq!(answer["confined"], true);
        let _ = std::fs::remove_dir_all(base);
    }
}
