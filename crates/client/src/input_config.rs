//! Steam Input bindings for a game (ISteamInput in our steamclient): the
//! controller_mappings VDF that maps an Xbox-style pad to the game's actions.
//! Looked up like Steam's client does: the player's own configuration
//! first, then the configuration the game ships, then the game's official
//! configurations (Workshop files listed in its app info).
//!
//! Only for games that have Steam Input on: many leave it off for Xbox pads
//! because they read them themselves, and Steam gives those no bindings.

use crate::ipc::protocol::Reply;
use model::AppId;
use net::Connection;
use proto::*;
use std::path::{Path, PathBuf};

/// Pads we read through XInput, best match first.
const TYPES: &[&str] = &["controller_xboxone", "controller_xbox360", "controller_xboxelite", "controller_generic", "controller_ps4", "controller_ps5"];

/// Xbox controllers in the app info's `config/steamconfigurator3rdpartynative`:
/// the kinds of controllers the game wants Steam Input for (1 PlayStation,
/// 2 Xbox). Steam's controller log calls it the "opted-in controller mask".
const XBOX: u64 = 2;

/// Whether Steam Input is on for Xbox pads (the only ones we read) unless the
/// player says otherwise. A game that doesn't say hasn't opted in.
fn on_by_default(info: &vdf::Obj) -> bool {
    info.path(&["config"]).and_then(|c| c.u64("steamconfigurator3rdpartynative")).unwrap_or(0) & XBOX != 0
}

fn is_mappings(text: &str) -> bool {
    text.contains("controller_mappings") && text.contains("game_action")
}

fn rank(text: &str) -> usize {
    TYPES.iter().position(|t| text.contains(&format!("\"{t}\""))).unwrap_or(TYPES.len())
}

/// The player's configurations: `<Steam>/steamapps/common/Steam Controller Configs/<account>/config/<app>/`.
fn player_config(steam_root: &Path, account: u32, app_id: AppId) -> Option<(String, PathBuf)> {
    let dir = steam_root.join("steamapps").join("common").join("Steam Controller Configs").join(account.to_string()).join("config").join(app_id.to_string());
    best_in(&dir, 1)
}

/// The best Xbox-style mappings file under `dir`.
fn best_in(dir: &Path, depth: u32) -> Option<(String, PathBuf)> {
    let mut found: Vec<(usize, String, PathBuf)> = Vec::new();
    fn walk(dir: &Path, depth: u32, found: &mut Vec<(usize, String, PathBuf)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, found);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vdf")) && e.metadata().map(|m| m.len() < 2_000_000).unwrap_or(false) {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    if is_mappings(&t) {
                        found.push((rank(&t), t, p));
                    }
                }
            }
        }
    }
    walk(dir, depth, &mut found);
    found.sort_by_key(|f| f.0);
    found.into_iter().next().map(|(_, t, p)| (t, p))
}

/// Workshop configurations the player picked per controller type
/// (`config/configset_<vid>-<pid>-….vdf`: "controller_config" { "<app>" { "workshop" "<id>" } }),
/// Xbox pads (Microsoft, 045e) first.
fn player_workshop_choices(steam_root: &Path, account: u32, app_id: AppId) -> Vec<u64> {
    let dir = steam_root.join("steamapps").join("common").join("Steam Controller Configs").join(account.to_string()).join("config");
    let mut sets: Vec<(u8, PathBuf)> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter_map(|p| {
                    let n = p.file_name()?.to_str()?.to_ascii_lowercase();
                    let order = if n.starts_with("configset_45e-") { 0 } else if n.starts_with("configset_controller_generic") || n.starts_with("configset_controller_xbox") { 1 } else { return None };
                    Some((order, p))
                })
                .collect()
        })
        .unwrap_or_default();
    sets.sort();
    sets.iter()
        .filter_map(|(_, p)| vdf::parse(&std::fs::read_to_string(p).ok()?).ok())
        .filter_map(|v| v.obj("controller_config")?.obj(&app_id.to_string())?.u64("workshop"))
        .collect()
}

/// A configuration from the Workshop (they belong to Steam's controller
/// configs app, 241100, not to the game).
async fn workshop_file(conn: &Connection, _app_id: AppId, id: u64) -> Option<String> {
    let req = CPublishedFileGetDetailsRequest { publishedfileids: vec![id], ..Default::default() };
    let r = conn.call::<_, CPublishedFileGetDetailsResponse>("PublishedFile.GetDetails#1", &req).await.ok()?;
    let d = r.publishedfiledetails.first()?;
    let url = Some(d.file_url().to_string()).filter(|u| !u.is_empty())?;
    let text = reqwest::get(&url).await.ok()?.text().await.ok()?;
    is_mappings(&text).then_some(text)
}

/// Official configurations from the app info, best match first:
/// `config/steamcontrollerconfigdetails/<file id>/controller_type`. Only the
/// ones for the public branch, which is called "default" there; one that
/// lists no branches is turned off.
fn official_files(info: &vdf::Obj) -> Vec<u64> {
    let Some(details) = info.path(&["config", "steamcontrollerconfigdetails"]) else { return Vec::new() };
    let mut files: Vec<(usize, u64)> = details
        .iter()
        .filter_map(|(id, v)| {
            let kind = v.as_obj()?.str("controller_type").unwrap_or_default();
            let branches = v.as_obj()?.str("enabled_branches").unwrap_or("default");
            branches.split(',').any(|b| matches!(b.trim(), "default" | "public")).then_some(())?;
            Some((TYPES.iter().position(|t| *t == kind).unwrap_or(TYPES.len()), id.parse().ok()?))
        })
        .collect();
    files.sort_by_key(|f| f.0);
    files.into_iter().map(|(_, id)| id).collect()
}

async fn official(conn: &Connection, app_id: AppId, info: &vdf::Obj) -> Option<(String, u64)> {
    for id in official_files(info) {
        if let Some(text) = workshop_file(conn, app_id, id).await {
            return Some((text, id));
        }
    }
    None
}

/// `choice`: the player turned Steam Input on or off for this game.
pub async fn config(conn: &Connection, app_id: AppId, me: u64, steam_root: &Path, install_dir: &Path, choice: Option<bool>) -> Reply {
    let off = |why: &str| {
        tracing::info!("Steam Input for {app_id}: {why}");
        Reply::InputConfig { bindings: String::new(), source: String::new() }
    };
    if choice == Some(false) {
        return off("turned off by the player");
    }
    let info = crate::pics::raw_app_info(conn, app_id).await;
    // Without the app info (Steam can't be reached) we don't know: go on with
    // what's on this PC.
    if choice.is_none() && info.as_ref().is_some_and(|i| !on_by_default(i)) {
        return off("off for Xbox-style pads by default, the game reads them itself");
    }
    let found = if let Some((t, p)) = player_config(steam_root, (me & 0xFFFF_FFFF) as u32, app_id) {
        Some((t, format!("your configuration ({})", p.display())))
    } else if let Some((t, id)) = async {
        for id in player_workshop_choices(steam_root, (me & 0xFFFF_FFFF) as u32, app_id) {
            if let Some(t) = workshop_file(conn, app_id, id).await {
                return Some((t, id));
            }
        }
        None
    }
    .await
    {
        Some((t, format!("your Workshop configuration ({id})")))
    } else if let Some((t, p)) = (!install_dir.as_os_str().is_empty()).then(|| best_in(install_dir, 3)).flatten() {
        Some((t, format!("the game's files ({})", p.display())))
    } else if let Some(info) = &info {
        official(conn, app_id, info).await.map(|(t, id)| (t, format!("official configuration (Workshop {id})")))
    } else {
        None
    };
    match found {
        Some((bindings, source)) => {
            tracing::info!("Steam Input for {app_id}: {source}");
            Reply::InputConfig { bindings, source }
        }
        None => off("no bindings for an Xbox-style pad"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(config: &str) -> vdf::Obj {
        vdf::parse(&format!("\"appinfo\" {{ \"config\" {{ {config} }} }}")).unwrap().obj("appinfo").cloned().unwrap()
    }

    #[test]
    fn steam_input_is_only_on_for_games_that_want_it_for_xbox_pads() {
        let native = |v: &str| on_by_default(&info(&format!("\"steamconfigurator3rdpartynative\" \"{v}\"")));
        assert!(!native("12"), "Horizon Forbidden West");
        assert!(!native("65532"), "God of War");
        assert!(!native("65533"), "ELDEN RING: PlayStation, but not Xbox");
        assert!(native("65535"), "Spacewar");
        assert!(!on_by_default(&info("")), "Hades doesn't say");
    }

    #[test]
    fn official_configurations_are_the_public_ones() {
        // From Horizon Forbidden West's app info.
        let i = info(
            r#""steamcontrollerconfigdetails" {
                "3183405103" { "controller_type" "controller_neptune" "enabled_branches" "default,latest_dev" }
                "3183566696" { "controller_type" "controller_xbox360" "enabled_branches" "default,latest_dev" }
                "3183572740" { "controller_type" "controller_xboxone" "enabled_branches" "default,latest_release" }
                "3193330238" { "controller_type" "controller_xboxone" "enabled_branches" "latest_dev" }
                "3193339618" { "controller_type" "controller_xbox360" "enabled_branches" "" }
            }"#,
        );
        assert_eq!(official_files(&i), [3183572740, 3183566696, 3183405103]);
        assert!(official_files(&info("")).is_empty());
    }

    #[test]
    fn prefers_xbox_mappings() {
        let dir = std::env::temp_dir().join("sir-input-config-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cfg")).unwrap();
        std::fs::write(dir.join("cfg").join("ps4.vdf"), "\"controller_mappings\" { \"controller_type\" \"controller_ps4\" \"binding\" \"game_action set a\" }").unwrap();
        std::fs::write(dir.join("cfg").join("xbox.vdf"), "\"controller_mappings\" { \"controller_type\" \"controller_xboxone\" \"binding\" \"game_action set a\" }").unwrap();
        std::fs::write(dir.join("other.vdf"), "\"AppState\" {}").unwrap();
        let (_, p) = best_in(&dir, 2).unwrap();
        assert!(p.ends_with("xbox.vdf"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
