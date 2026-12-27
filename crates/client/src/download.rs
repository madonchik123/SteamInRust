//! Installing and updating games: picks depots, gets keys and manifests
//! through the CM connection, then hands the transfer to the `depot` crate.

use model::{AppId, DownloadPhase, DownloadStatus, OwnedApp};
use net::{Connection, emsg, eresult};
use proto::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstallRequest {
    pub app_id: AppId,
    /// Library folder (the one that contains `steamapps`).
    pub library: PathBuf,
    /// Steam install root (for `depotcache`).
    pub steam_root: PathBuf,
    pub branch: String,
    /// Steam language name, e.g. "english", "russian".
    pub language: String,
    pub skip_dlc: Vec<AppId>,
    /// DLC the user turned on after installing: added on this update.
    #[serde(default)]
    pub add_dlc: Vec<AppId>,
    /// The system whose version to install ("windows" for Steam Play on a
    /// Mac); empty = this system's. An installed game keeps the version it
    /// has (see [`target_os`]).
    #[serde(default)]
    pub os: String,
    /// An update SteamInRust queued by itself, not one the player asked for:
    /// it keeps to the hours picked for automatic updates.
    #[serde(default)]
    pub auto: bool,
    /// A check found damaged files: look at every file, and replace what's
    /// damaged even if the game is up to date.
    #[serde(default)]
    pub check: bool,
}

/// Whether automatic updates may run at `hour` (0-23), given the hours
/// picked for them: from the first up to the second, past midnight too.
/// `None`, or the same hour twice, is the whole day.
pub(crate) fn in_hours(hours: Option<(u8, u8)>, hour: u8) -> bool {
    match hours {
        Some((from, to)) if from < to => (from..to).contains(&hour),
        Some((from, to)) if from > to => hour >= from || hour < to,
        _ => true,
    }
}

/// Take the next download to start: the first one, skipping automatic
/// updates outside their hours (they keep their place).
pub(crate) fn take_next(queue: &mut std::collections::VecDeque<InstallRequest>, in_hours: bool) -> Option<InstallRequest> {
    let at = queue.iter().position(|q| in_hours || !q.auto)?;
    queue.remove(at)
}

/// The system whose version an install gets: what's installed already
/// (the app manifest's `platform_override_source` for a Windows version on
/// a Mac), else what the request asks for, else this system's.
pub fn target_os(req: &InstallRequest) -> String {
    let path = req.library.join("steamapps").join(format!("appmanifest_{}.acf", req.app_id));
    let doc = std::fs::read_to_string(path).ok().and_then(|t| vdf::parse(&t).ok());
    if let Some(doc) = &doc {
        let installed = doc.path(&["AppState", "InstalledDepots"]).is_some_and(|d| d.iter().next().is_some());
        if installed {
            let source = doc.path(&["AppState", "UserConfig"]).and_then(|u| u.str("platform_override_source")).map(|s| s.trim().to_lowercase());
            return source.filter(|s| !s.is_empty()).unwrap_or_else(|| model::THIS_OS.to_string());
        }
    }
    if req.os.trim().is_empty() { model::THIS_OS.to_string() } else { req.os.trim().to_lowercase() }
}

/// Choose the depots a 64-bit install for `os` needs. `installed` = the
/// depots on disk now (empty for a new install). Like Steam, a new install
/// gets the owned DLC, and an update only keeps the DLC already installed
/// (plus any the user turned on), so owned-but-uninstalled DLC never turns
/// an update into a multi-gigabyte download.
pub fn pick_depots_for<'a>(os: &str, app: &'a OwnedApp, owned: &HashSet<AppId>, req: &InstallRequest, installed: &HashSet<u32>) -> Vec<&'a model::DepotInfo> {
    let os_ok = |d: &&model::DepotInfo| model::os_matches(&d.os, os);
    let lang_ok = |d: &&model::DepotInfo| d.language.is_empty() || d.language == req.language;
    // An update keeps every depot already installed (its language, 32 or
    // 64-bit), like Steam; the OS/language/arch choice is for new content.
    let was = |d: &&model::DepotInfo| installed.contains(&d.id);
    let mut out: Vec<&model::DepotInfo> = app
        .depots
        .iter()
        .filter(|d| was(d) || (os_ok(d) && lang_ok(d)))
        .filter(|d| !d.low_violence && !d.shared_install && !d.manifests.is_empty())
        .filter(|d| match d.dlc_app {
            Some(dlc) => owned.contains(&dlc) && !req.skip_dlc.contains(&dlc) && (installed.is_empty() || was(d) || req.add_dlc.contains(&dlc)),
            None => true,
        })
        .collect();
    // Prefer 64-bit depots when both exist (but never drop an installed one).
    let has64 = out.iter().any(|d| d.arch == "64");
    if has64 {
        out.retain(|d| d.arch != "32" || was(d));
    }
    // Fall back to English content if the chosen language has none.
    if out.iter().all(|d| d.language.is_empty()) && req.language != "english" {
        let mut en = req.clone();
        en.language = "english".into();
        let extra: Vec<&model::DepotInfo> = app.depots.iter().filter(os_ok).filter(|d| d.language == "english").collect();
        out.extend(extra);
    }
    out
}

/// Bytes a new install of `os`'s version downloads for this account (the
/// depots [`pick_depots_for`] takes, by Steam's manifest sizes). 0 = Steam
/// has no files of that version for this account.
pub fn version_size(os: &str, app: &OwnedApp, owned: &HashSet<AppId>, branch: &str, language: &str) -> u64 {
    let req = InstallRequest { app_id: app.app_id, library: PathBuf::new(), steam_root: PathBuf::new(), branch: branch.into(), language: language.into(), skip_dlc: vec![], add_dlc: vec![], os: os.into(), auto: false, check: false };
    pick_depots_for(os, app, owned, &req, &HashSet::new()).iter().filter_map(|d| d.manifest(branch)).map(|m| m.1).sum()
}

/// A new install whose files add up to nothing: the version picked is empty
/// for this account, and the game would show as installed but not start.
pub const EMPTY_VERSION: &str = "Steam has no files of this version of the game for your account. If it has a Windows version, install that one through Steam Play.";

/// The library folder is read-only for this Windows account (Steam's own
/// background service can still write there, SteamInRust can't). Checked
/// before downloading: otherwise the whole game downloads and then never
/// shows as installed, because its app manifest can't be written.
pub const LIBRARY_READ_ONLY: &str = "SteamInRust can't write to this library folder (only administrators can change it), so the game would download but never show as installed. Install it in another folder, or give your Windows account write access to this one.";

/// Can this account write what an install of `dir` (a game folder inside
/// `<library>/steamapps/common`) needs: the app manifest in `steamapps` and
/// the game's files (its folder, or `common` to create it)?
pub fn can_install_into(library: &Path, dir: &Path) -> bool {
    let apps = library.join("steamapps");
    let common = apps.join("common");
    if std::fs::create_dir_all(&common).is_err() {
        return false;
    }
    let files = if dir.is_dir() { dir } else { common.as_path() };
    can_write_in(&apps) && can_write_in(files)
}

/// The same answer as [`can_install_into`], without creating any folder:
/// for a window that only shows the choice. A folder that isn't there yet
/// needs the nearest one that is there writable (where `create_dir_all`
/// would start).
pub fn could_install_into(library: &Path, dir: &Path) -> bool {
    let apps = library.join("steamapps");
    if !apps.is_dir() {
        return apps.ancestors().skip(1).find(|a| a.is_dir()).is_some_and(can_write_in);
    }
    let common = apps.join("common");
    let files = if dir.is_dir() {
        dir
    } else if common.is_dir() {
        common.as_path()
    } else {
        apps.as_path()
    };
    can_write_in(&apps) && (files == apps.as_path() || can_write_in(files))
}

/// Create and remove a small file in `dir`.
fn can_write_in(dir: &Path) -> bool {
    // A name already taken (left by a run that was killed) proves nothing
    // about writing today: try the next one.
    for n in 0..8 {
        let probe = dir.join(format!(".sirwrite-{}-{n}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(f) => {
                drop(f);
                let _ = std::fs::remove_file(&probe);
                return true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&probe);
            }
            Err(_) => return false,
        }
    }
    false
}

/// How the player knows a system.
pub fn os_name(os: &str) -> &'static str {
    match os {
        "macos" => "macOS",
        "linux" => "Linux",
        _ => "Windows",
    }
}

pub async fn content_servers(conn: &Connection, cell_id: u32) -> Result<Vec<depot::Server>, String> {
    let r: CContentServerDirectoryGetServersForSteamPipeResponse = conn
        .call(
            "ContentServerDirectory.GetServersForSteamPipe#1",
            &CContentServerDirectoryGetServersForSteamPipeRequest { cell_id: Some(cell_id), max_servers: Some(20), ..Default::default() },
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(r.servers
        .into_iter()
        .filter(|s| matches!(s.r#type(), "SteamCache" | "CDN"))
        .map(|s| depot::Server {
            host: if s.vhost().is_empty() { s.host().to_string() } else { s.vhost().to_string() },
            https: !s.https_support().is_empty() && !s.https_support().eq_ignore_ascii_case("none"),
            load: s.weighted_load(),
        })
        .filter(|s| s.https && depot::cdn::valid_host(&s.host))
        .collect())
}

pub(crate) async fn depot_key(conn: &Connection, app: AppId, depot: u32) -> Result<Vec<u8>, String> {
    let reply = conn
        .request(emsg::CLIENT_GET_DEPOT_DECRYPTION_KEY, &CMsgClientGetDepotDecryptionKey { depot_id: Some(depot), app_id: Some(app) })
        .await
        .map_err(|e| e.to_string())?;
    let r: CMsgClientGetDepotDecryptionKeyResponse = reply.body().map_err(|e| e.to_string())?;
    if r.eresult() == eresult::ACCESS_DENIED {
        // For content this means the license doesn't include this depot
        // (optional content, another region's files, a DLC you don't own).
        return Err(format!("your license doesn't include depot {depot}"));
    }
    if r.eresult() != eresult::OK {
        return Err(eresult::describe(r.eresult(), &format!("depot {depot}")));
    }
    Ok(r.depot_encryption_key().to_vec())
}

pub(crate) async fn request_code(conn: &Connection, app: AppId, depot: u32, gid: u64, branch: &str) -> u64 {
    conn.call::<_, CContentServerDirectoryGetManifestRequestCodeResponse>(
        "ContentServerDirectory.GetManifestRequestCode#1",
        &CContentServerDirectoryGetManifestRequestCodeRequest {
            app_id: Some(app),
            depot_id: Some(depot),
            manifest_id: Some(gid),
            app_branch: Some(branch.to_string()),
            branch_password_hash: None,
        },
    )
    .await
    .map(|r| r.manifest_request_code())
    .unwrap_or(0)
}

/// Added to a game's `StateFlags` while an update writes into its installed
/// files: files corrupt (128) and update started (1024). Whoever completes an
/// update, the official client included, takes them out.
const UPDATING: u64 = 128 | 1024;

/// Shown when an update that can't be taken back is cancelled.
const HALFWAY: &str = "The update was already changing the game's files. It has to finish before you can play.";

fn app_manifest_path(library: &Path, app_id: AppId) -> PathBuf {
    library.join("steamapps").join(format!("appmanifest_{app_id}.acf"))
}

/// A value from the game's app manifest.
fn app_state(library: &Path, app_id: AppId, key: &str) -> Option<String> {
    let doc = vdf::parse(&std::fs::read_to_string(app_manifest_path(library, app_id)).ok()?).ok()?;
    doc.obj("AppState")?.str(key).map(String::from)
}

/// Whether the game's files are as an update of ours left them, unfinished.
fn is_updating(library: &Path, app_id: AppId) -> bool {
    app_state(library, app_id, "StateFlags").and_then(|f| f.parse::<u64>().ok()).is_some_and(|f| f & UPDATING == UPDATING)
}

/// Note in the game's app manifest that its files are being changed, or are
/// complete again. Everything else in there stays.
fn set_updating(req: &InstallRequest, on: bool) -> std::io::Result<()> {
    use std::io::Write;
    let path = app_manifest_path(&req.library, req.app_id);
    let invalid = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
    let mut doc = vdf::parse(&std::fs::read_to_string(&path)?).map_err(|e| invalid(e.to_string()))?;
    let state = doc.0.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("AppState")).map(|(_, v)| v);
    let Some(vdf::Value::Obj(state)) = state else { return Err(invalid("no AppState".into())) };
    let flags = state.u64("StateFlags").unwrap_or(4);
    let flags = vdf::Value::Str((if on { flags | UPDATING } else { flags & !UPDATING }).to_string());
    match state.0.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("StateFlags")) {
        Some((_, v)) => *v = flags,
        None => state.0.push(("StateFlags".into(), flags)),
    }
    // On the disk before the first file changes.
    let tmp = path.with_extension("acf.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(vdf::write(&doc).as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, &path)
}

/// Find the Steam library root containing `dir` (the parent of `steamapps`),
/// handling nested `installdir` folders like `steamapps/common/Vendor/Game`.
fn library_root(dir: &Path) -> &Path {
    dir.ancestors()
        .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("steamapps")))
        .and_then(|p| p.parent())
        .unwrap_or_else(|| dir.ancestors().nth(3).unwrap_or(dir))
}

/// Whether the game in `dir` can't run because an update to its files hasn't
/// finished.
pub(crate) fn half_updated(app_id: AppId, dir: &Path) -> bool {
    is_updating(library_root(dir), app_id) && depot::patch::begun(dir)
}

/// Held while an update is being taken back: the next one waits for that.
static TAKING_BACK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Put the installed files back as they were before an update that was
/// cancelled. `false` if they're now part old, part new.
fn take_back(req: &InstallRequest, dir: &Path) -> bool {
    let _guard = TAKING_BACK.lock().unwrap_or_else(|e| e.into_inner());
    if !is_updating(&req.library, req.app_id) {
        // Nothing was changed, or something else has updated the game since:
        // what we noted is of no use any more.
        let _ = depot::patch::remove_journal(dir);
        depot::resume::Record::remove(dir);
        return true;
    }
    match depot::patch::undo(dir) {
        Ok(true) => {
            if let Err(e) = set_updating(req, false) {
                tracing::warn!("couldn't update the app manifest of {}: {e}", req.app_id);
            }
            true
        }
        Ok(false) => false,
        Err(e) => {
            tracing::warn!("couldn't take back the update of {}: {e}", req.app_id);
            false
        }
    }
}

/// Read what's installed now: depot -> manifest id (from the app manifest).
fn installed_manifests(req: &InstallRequest) -> Vec<(u32, u64)> {
    let path = app_manifest_path(&req.library, req.app_id);
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(doc) = vdf::parse(&text) else { return Vec::new() };
    doc.path(&["AppState", "InstalledDepots"])
        .map(|d| d.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_obj()?.u64("manifest")?))).collect())
        .unwrap_or_default()
}

pub fn status(app_id: AppId, p: &depot::Progress, speed: u64) -> DownloadStatus {
    DownloadStatus {
        app_id,
        phase: match p.phase() {
            depot::Phase::Preparing => DownloadPhase::Preparing,
            depot::Phase::Checking => DownloadPhase::Checking,
            depot::Phase::Downloading => DownloadPhase::Downloading,
            depot::Phase::Finishing => DownloadPhase::Finishing,
            depot::Phase::Done => DownloadPhase::Done,
        },
        downloaded: p.downloaded.load(Ordering::Relaxed),
        download_total: p.download_total.load(Ordering::Relaxed),
        disk_done: p.disk_done.load(Ordering::Relaxed),
        disk_total: p.disk_total.load(Ordering::Relaxed),
        speed,
        paused: p.paused.load(Ordering::Relaxed),
        error: None,
        reused: 0,
        notes: p.notes.lock().map(|n| n.clone()).unwrap_or_default(),
        install_dir: None,
        disk_speed: 0,
    }
}

pub(crate) fn install_folder_name(app: &OwnedApp) -> Result<String, String> {
    if !app.install_dir.is_empty() {
        return depot::install::validate_folder_name(&app.install_dir).map_err(|e| e.to_string());
    }
    if app.name.is_empty() || app.name == "." || app.name == ".." || app.name.contains(['/', '\\', '\0']) {
        return Err(format!("unsafe app folder name: {:?}", app.name));
    }
    let sanitized: String = app
        .name
        .chars()
        .map(|c| if matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    let trimmed = sanitized.trim_end_matches([' ', '.']);
    depot::install::validate_folder_name(trimmed).map_err(|e| e.to_string())
}

/// Run one install/update to completion.
pub async fn run(
    conn: Connection,
    app: OwnedApp,
    owned: HashSet<AppId>,
    req: InstallRequest,
    cell_id: u32,
    preferred_host: Option<String>,
    owner: u64,
    patching: depot::Patching,
    progress: Arc<depot::Progress>,
) -> Result<depot::Report, String> {
    progress.set_phase(depot::Phase::Preparing);
    let _ = tokio::task::spawn_blocking(|| drop(TAKING_BACK.lock())).await;
    let folder = install_folder_name(&app)?;
    let common = req.library.join("steamapps").join("common");
    let dir = depot::install::resolve_inside(&common, &folder).map_err(|e| e.to_string())?;
    if !can_install_into(&req.library, &dir) {
        tracing::warn!("can't write to {}: refusing to download {}", req.library.display(), app.app_id);
        return Err(LIBRARY_READ_ONLY.into());
    }
    let old = installed_manifests(&req);
    let on_disk: HashSet<u32> = old.iter().map(|(d, _)| *d).collect();
    let os = target_os(&req);
    let depots = pick_depots_for(&os, &app, &owned, &req, &on_disk);
    if depots.is_empty() {
        return Err(format!("{} has no downloadable content for {}", app.name, os_name(&os)));
    }
    let mut cdn = depot::Cdn::new(content_servers(&conn, cell_id).await?);
    if let Some(host) = preferred_host {
        cdn = cdn.prefer(&host);
    }
    let cdn = Arc::new(cdn);
    if cdn.server_count() == 0 {
        return Err("Steam returned no HTTPS content servers".into());
    }
    cdn.rank().await;

    let mut jobs = Vec::new();
    let mut raw_manifests: Vec<(u32, u64, Vec<u8>)> = Vec::new();
    let mut installed = Vec::new();
    // Installed depots left untouched this time (couldn't get their key).
    let mut kept: Vec<(u32, u64, u64, Option<AppId>)> = Vec::new();
    let picked: HashSet<u32> = depots.iter().map(|d| d.id).collect();
    for d in depots {
        let Some((gid, size)) = d.manifest(&req.branch) else { continue };
        let key = match depot_key(&conn, app.app_id, d.id).await {
            Ok(k) => k,
            Err(e) => {
                // Usually a depot this account doesn't own (optional content);
                // Steam's client skips these too. Shown on the Downloads page.
                tracing::info!("skipping depot {}: {e}", d.id);
                if let Ok(mut n) = progress.notes.lock() {
                    n.push(e);
                }
                // Already installed: keep it (and its record) as it is.
                if let Some((_, m)) = old.iter().find(|(dep, _)| *dep == d.id) {
                    kept.push((d.id, *m, 0, d.dlc_app));
                }
                continue;
            }
        };
        let code = request_code(&conn, app.app_id, d.id, gid, &req.branch).await;
        let raw = cdn.manifest(d.id, gid, code).await.map_err(|e| e.to_string())?;
        let unzipped = depot::Manifest::unzip_cdn(&raw).map_err(|e| e.to_string())?;
        let mut manifest = depot::Manifest::parse(&unzipped).map_err(|e| e.to_string())?;
        manifest.decrypt_names(&key).map_err(|e| e.to_string())?;
        raw_manifests.push((d.id, gid, unzipped));
        let old_manifest = old
            .iter()
            .find(|(dep, _)| *dep == d.id)
            .and_then(|(dep, m)| std::fs::read(req.steam_root.join("depotcache").join(format!("{dep}_{m}.manifest"))).ok())
            .and_then(|b| depot::Manifest::parse(&b).ok())
            .and_then(|mut m| {
                if m.encrypted_names {
                    m.decrypt_names(&key).ok()?;
                }
                Some(m)
            });
        installed.push((d.id, gid, size.max(manifest.original_size), d.dlc_app));
        jobs.push(depot::DepotJob { depot: d.id, manifest, key, old: old_manifest });
    }
    if jobs.is_empty() {
        return Err("This account can't download any of this game's content".into());
    }

    // Make sure it fits (a rough upper bound: the full new size).
    let need: u64 = jobs.iter().map(|j| j.manifest.original_size).sum();
    if need == 0 && old.is_empty() {
        return Err(EMPTY_VERSION.into());
    }
    if let Ok(free) = fs4::available_space(&req.library) {
        let have: u64 = dir_size(&dir);
        if need > free + have {
            return Err(format!("Not enough disk space: needs {} MB more", (need - free - have) / 1_048_576));
        }
    }

    let manifests: Vec<depot::Manifest> = jobs.iter().map(|j| j.manifest.clone()).collect();
    // Depots installed before but not wanted now: only DLC the user turned
    // off. Anything else not picked (unknown to Steam's app info now, say)
    // is left alone rather than deleted.
    let dropped: Vec<(u32, u64)> = old
        .iter()
        .filter(|(d, _)| !picked.contains(d))
        .filter(|(d, _)| app.depots.iter().find(|x| x.id == *d).and_then(|x| x.dlc_app).is_some_and(|dlc| req.skip_dlc.contains(&dlc) || !owned.contains(&dlc)))
        .copied()
        .collect();
    // Installed depots neither updated nor removed keep their record.
    for (d, m) in &old {
        if !picked.contains(d) && !dropped.iter().any(|(x, _)| x == d) {
            kept.push((*d, *m, 0, app.depots.iter().find(|x| x.id == *d).and_then(|x| x.dlc_app)));
        }
    }
    installed.extend(kept.iter().copied());
    // A new install creates its folder; an update writes into the game's.
    // The folder is marked as new until the game is complete, so a new
    // install resumed after a restart is still cleaned up fully if cancelled.
    let fresh = is_new_install(&old, &dir);
    let marker = dir.join(NEW_INSTALL);
    if fresh {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let _ = std::fs::write(&marker, b"");
    }
    // Steam's shared redistributables (DirectX, Visual C++...) the game uses,
    // into their own folder (`Steamworks Shared`), like Steam.
    let shared = match install_shared(&conn, &cdn, &app, &req, &os, &progress).await {
        Ok(s) => s,
        Err(e) if e == depot::Error::Cancelled.to_string() || e == depot::Error::Stopped.to_string() => return Err(e),
        Err(e) => {
            tracing::warn!("shared redistributables of {}: {e}", app.name);
            Vec::new()
        }
    };
    // Files are patched where they are only in an installed game, whose app
    // manifest says so meanwhile.
    let mut how = depot::Patching {
        in_place: patching.in_place && !old.is_empty(),
        unfinished: is_updating(&req.library, req.app_id),
        installed_at: app_state(&req.library, req.app_id, "LastUpdated").and_then(|t| t.parse().ok()),
        check: req.check,
        ..patching
    };
    if how.in_place && let Err(e) = set_updating(&req, true) {
        tracing::warn!("couldn't update the app manifest of {}, building changed files anew: {e}", app.name);
        how.in_place = false;
    }
    let result = depot::update(cdn, &dir, jobs, how, progress).await;
    if result.is_err() && (how.in_place || how.unfinished) && !depot::patch::begun(&dir) {
        // It ended before any installed file changed.
        let _ = set_updating(&req, false);
    }
    let report = match result {
        Ok(r) => r,
        Err(depot::Error::Cancelled) => {
            let (at, back) = (dir.clone(), req.clone());
            let as_before = tokio::task::spawn_blocking(move || take_back(&back, &at)).await.unwrap_or(false);
            // Unfinished files are reserved at full size: give the space back.
            remove_unfinished(&req, &dir, fresh);
            // An update that was adding depots (e.g. DLC): undo those too,
            // finished files included, so the game is as it was.
            let added: Vec<&depot::Manifest> = manifests.iter().filter(|m| !on_disk.contains(&m.depot)).collect();
            if !fresh && !added.is_empty() {
                remove_added(&req, &dir, &added, &old);
            }
            return Err(if as_before { depot::Error::Cancelled.to_string() } else { HALFWAY.into() });
        }
        Err(e) => return Err(e.to_string()),
    };

    // Leftovers of earlier interrupted attempts are junk once it's complete.
    remove_unfinished(&req, &dir, false);
    if !dropped.is_empty() {
        remove_dropped(&req, &dir, &dropped, &manifests);
    }
    // Leave the exact Valve-signed CDN manifests in depotcache so the official
    // Steam client accepts them without re-downloading or re-validating.
    let cache = req.steam_root.join("depotcache");
    let _ = std::fs::create_dir_all(&cache);
    for (depot, gid, bytes) in &raw_manifests {
        let _ = std::fs::write(cache.join(format!("{depot}_{gid}.manifest")), bytes);
    }
    let scripts = install_scripts(&manifests, &req, app.app_id);
    write_app_manifest(&req, &app, &folder, &installed, need, owner, &scripts, &shared, &os).map_err(|e| e.to_string())?;
    let cleaned = clean_official_steam_download_state(&req.library, app.app_id);
    if cleaned > 0 {
        tracing::info!("removed {cleaned} stale official Steam download entries for {}", app.name);
    }
    let _ = std::fs::remove_file(&marker);
    Ok(report)
}

/// The install scripts (`installscript.vdf`, flagged in the manifests) per
/// depot, for the app manifest's `InstallScripts` like Steam writes. Depots
/// not downloaded this time keep what the old app manifest said.
fn install_scripts(manifests: &[depot::Manifest], req: &InstallRequest, app_id: AppId) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = manifests
        .iter()
        .filter_map(|m| m.files.iter().find(|f| f.install_script).map(|f| (m.depot, f.name.replace('/', "\\"))))
        .collect();
    let old = std::fs::read_to_string(req.library.join("steamapps").join(format!("appmanifest_{app_id}.acf"))).ok().and_then(|t| vdf::parse(&t).ok());
    if let Some(list) = old.as_ref().and_then(|d| d.path(&["AppState", "InstallScripts"])) {
        for (depot, rel) in list.iter() {
            if let (Ok(d), Some(rel)) = (depot.parse::<u32>(), rel.as_str()) {
                if !manifests.iter().any(|m| m.depot == d) && !out.iter().any(|(x, _)| *x == d) {
                    out.push((d, rel.to_string()));
                }
            }
        }
    }
    out
}

/// Download the shared redistributable depots a game lists (another app's
/// depots, e.g. 228980 "Steamworks Common Redistributables") into that
/// app's folder, and keep its app manifest (depots and install scripts) up
/// to date like Steam does. Already-current depots are skipped. Returns the
/// game's shared depots with the app they come from.
async fn install_shared(conn: &Connection, cdn: &Arc<depot::Cdn>, app: &OwnedApp, req: &InstallRequest, os: &str, progress: &Arc<depot::Progress>) -> Result<Vec<(u32, AppId)>, String> {
    let wanted: Vec<(u32, AppId)> = app
        .depots
        .iter()
        .filter(|d| d.shared_install && model::os_matches(&d.os, os))
        .filter_map(|d| Some((d.id, d.from_app?)))
        .collect();
    let mut by_app: std::collections::BTreeMap<AppId, Vec<u32>> = Default::default();
    for (depot, from) in &wanted {
        by_app.entry(*from).or_default().push(*depot);
    }
    for (from, depots) in by_app {
        let Some(info) = crate::pics::raw_app_info(conn, from).await else { continue };
        let source = crate::pics::parse_depots(&info);
        let install_dir = depot::install::validate_folder_name(info.path(&["config"]).and_then(|c| c.str("installdir")).unwrap_or("Steamworks Shared"))
            .map_err(|e| e.to_string())?;
        let name = info.path(&["common"]).and_then(|c| c.str("name")).unwrap_or("Steamworks Common Redistributables").to_string();
        let common = req.library.join("steamapps").join("common");
        let dir = depot::install::resolve_inside(&common, &install_dir).map_err(|e| e.to_string())?;
        let acf_path = req.library.join("steamapps").join(format!("appmanifest_{from}.acf"));
        let acf = std::fs::read_to_string(&acf_path).ok().and_then(|t| vdf::parse(&t).ok());
        let have = |depot: u32| acf.as_ref().and_then(|d| d.path(&["AppState", "InstalledDepots", &depot.to_string()])).and_then(|o| o.u64("manifest"));
        let mut jobs = Vec::new();
        let mut raw_manifests: Vec<(u32, u64, Vec<u8>)> = Vec::new();
        for depot in depots {
            let Some((gid, _)) = source.iter().find(|d| d.id == depot).and_then(|d| d.manifest("public")) else { continue };
            if have(depot) == Some(gid) && dir.exists() {
                continue;
            }
            let key = match depot_key(conn, from, depot).await {
                Ok(k) => k,
                Err(_) => match depot_key(conn, app.app_id, depot).await {
                    Ok(k) => k,
                    Err(e) => {
                        tracing::info!("shared depot {depot}: {e}");
                        continue;
                    }
                },
            };
            let code = request_code(conn, from, depot, gid, "public").await;
            let raw = cdn.manifest(depot, gid, code).await.map_err(|e| e.to_string())?;
            let unzipped = depot::Manifest::unzip_cdn(&raw).map_err(|e| e.to_string())?;
            let mut manifest = depot::Manifest::parse(&unzipped).map_err(|e| e.to_string())?;
            manifest.decrypt_names(&key).map_err(|e| e.to_string())?;
            raw_manifests.push((depot, gid, unzipped));
            let old = have(depot)
                .and_then(|m| std::fs::read(req.steam_root.join("depotcache").join(format!("{depot}_{m}.manifest"))).ok())
                .and_then(|b| depot::Manifest::parse(&b).ok())
                .and_then(|mut m| {
                    if m.encrypted_names {
                        m.decrypt_names(&key).ok()?;
                    }
                    Some(m)
                });
            jobs.push(depot::DepotJob { depot, manifest, key, old });
        }
        if jobs.is_empty() {
            continue;
        }
        tracing::info!("installing {} shared depot(s) of {name} for {}", jobs.len(), app.name);
        let manifests: Vec<depot::Manifest> = jobs.iter().map(|j| j.manifest.clone()).collect();
        depot::install(cdn.clone(), &dir, jobs, progress.clone()).await.map_err(|e| e.to_string())?;
        let cache = req.steam_root.join("depotcache");
        let _ = std::fs::create_dir_all(&cache);
        for (depot, gid, bytes) in &raw_manifests {
            let _ = std::fs::write(cache.join(format!("{depot}_{gid}.manifest")), bytes);
        }
        write_shared_manifest(&acf_path, acf.as_ref(), from, &name, &install_dir, &manifests).map_err(|e| e.to_string())?;
    }
    Ok(wanted)
}

/// The shared app's manifest (`appmanifest_228980.acf`): its depots and
/// their install scripts, merged with what was there.
fn write_shared_manifest(path: &std::path::Path, old: Option<&vdf::Obj>, app_id: AppId, name: &str, install_dir: &str, new: &[depot::Manifest]) -> std::io::Result<()> {
    let old_state = old.and_then(|d| d.obj("AppState"));
    let mut depots: Vec<(String, u64, u64)> = old_state
        .and_then(|s| s.obj("InstalledDepots"))
        .map(|o| o.iter().filter_map(|(k, v)| Some((k.to_string(), v.as_obj()?.u64("manifest")?, v.as_obj()?.u64("size").unwrap_or(0)))).collect())
        .unwrap_or_default();
    let mut scripts: Vec<(String, String)> = old_state
        .and_then(|s| s.obj("InstallScripts"))
        .map(|o| o.iter().filter_map(|(k, v)| Some((k.to_string(), v.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    for m in new {
        let id = m.depot.to_string();
        depots.retain(|(d, _, _)| *d != id);
        depots.push((id.clone(), m.gid, m.original_size));
        scripts.retain(|(d, _)| *d != id);
        if let Some(f) = m.files.iter().find(|f| f.install_script) {
            scripts.push((id, f.name.replace('/', "\\")));
        }
    }
    depots.sort();
    scripts.sort();
    let mut installed = vdf::Obj::default();
    for (d, gid, size) in &depots {
        installed = installed.with_obj(d, vdf::Obj::default().with("manifest", gid.to_string()).with("size", size.to_string()));
    }
    let mut list = vdf::Obj::default();
    for (d, rel) in &scripts {
        list = list.with(d, rel);
    }
    let size: u64 = depots.iter().map(|(_, _, s)| s).sum();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let state = vdf::Obj::default()
        .with("appid", app_id.to_string())
        .with("universe", "1")
        .with("name", name)
        .with("StateFlags", "4")
        .with("installdir", install_dir)
        .with("LastUpdated", now.to_string())
        .with("SizeOnDisk", size.to_string())
        .with_obj("InstalledDepots", installed)
        .with_obj("InstallScripts", list);
    std::fs::write(path, vdf::write(&vdf::Obj::default().with_obj("AppState", state)))
}

/// Marks a game folder this client created for a download that hasn't
/// finished yet.
const NEW_INSTALL: &str = ".sirnew";

/// A first install (not an update): Steam has no record of the game being
/// installed, and the folder doesn't exist yet or was created by a download
/// of ours that never finished.
fn is_new_install(installed: &[(u32, u64)], dir: &Path) -> bool {
    installed.is_empty() && (!dir.exists() || dir.join(NEW_INSTALL).exists())
}

pub fn game_dir(req: &InstallRequest, app: &OwnedApp) -> PathBuf {
    req.library.join("steamapps").join("common").join(if app.install_dir.is_empty() { &app.name } else { &app.install_dir })
}

/// A download taken off the queue before it ran again (one left from the
/// last session, say): remove what its earlier attempts left on disk, as
/// cancelling a running download does. An update keeps the installed game,
/// with what it changed so far taken back.
pub fn discard(req: &InstallRequest, app: &OwnedApp) {
    let Ok(folder) = install_folder_name(app) else {
        return;
    };
    let common = req.library.join("steamapps").join("common");
    let Ok(dir) = depot::install::resolve_inside(&common, &folder) else {
        return;
    };
    if !dir.exists() {
        return;
    }
    let fresh = is_new_install(&installed_manifests(req), &dir);
    if !fresh {
        take_back(req, &dir);
    }
    remove_unfinished(req, &dir, fresh);
}

/// Delete the files of depots that are no longer installed (a DLC turned
/// off), except files another installed depot still has.
fn remove_dropped(req: &InstallRequest, dir: &Path, dropped: &[(u32, u64)], kept: &[depot::Manifest]) {
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    let keep: HashSet<String> = kept.iter().flat_map(|m| m.files.iter().map(|f| norm(&f.name))).collect();
    let cache = req.steam_root.join("depotcache");
    for (depot, gid) in dropped {
        let Some(m) = std::fs::read(cache.join(format!("{depot}_{gid}.manifest"))).ok().and_then(|b| depot::Manifest::parse(&b).ok()) else {
            tracing::warn!("depot {depot} dropped but its manifest isn't cached; its files stay");
            continue;
        };
        let mut removed = 0;
        for f in m.files.iter().filter(|f| !f.directory) {
            if keep.contains(&norm(&f.name)) {
                continue;
            }
            if let Ok(path) = depot::install::resolve_inside(dir, &f.name)
                && std::fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
        tracing::info!("depot {depot} no longer installed: removed {removed} files");
    }
}

/// After a cancelled update: delete the files of depots it was adding,
/// except files the depots installed before also have.
fn remove_added(req: &InstallRequest, dir: &Path, added: &[&depot::Manifest], before: &[(u32, u64)]) {
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    let cache = req.steam_root.join("depotcache");
    let keep: HashSet<String> = before
        .iter()
        .filter_map(|(d, g)| std::fs::read(cache.join(format!("{d}_{g}.manifest"))).ok().and_then(|b| depot::Manifest::parse(&b).ok()))
        .flat_map(|m| m.files.into_iter().map(|f| norm(&f.name)))
        .collect();
    let mut removed = 0;
    for m in added {
        for f in m.files.iter().filter(|f| !f.directory && !keep.contains(&norm(&f.name))) {
            if let Ok(path) = depot::install::resolve_inside(dir, &f.name)
                && std::fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
    }
    tracing::info!("cancelled: removed {removed} files of depots this update was adding");
}

/// After a cancelled download: delete the folder of a new install, or just
/// the unfinished `*.sirpart` files of an update (the game stays playable).
fn remove_unfinished(req: &InstallRequest, dir: &Path, fresh: bool) {
    // Only ever inside <library>/steamapps/common/<game>.
    let common = req.library.join("steamapps").join("common");
    if let Err(e) = local::validate_common_child(&common, dir) {
        tracing::warn!("cancelled: {e}");
        return;
    }
    let Ok(common_meta) = std::fs::symlink_metadata(&common) else {
        return;
    };
    if local::is_symlink_or_reparse(&common_meta) || !common_meta.is_dir() {
        tracing::warn!("cancelled: refusing symlink or non-directory {}", common.display());
        return;
    }
    let dir_meta = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!("cancelled: couldn't inspect {}: {e}", dir.display());
            return;
        }
    };
    if local::is_symlink_or_reparse(&dir_meta) {
        if fresh {
            match local::unlink_symlink_or_junction(dir, &dir_meta) {
                Ok(()) => tracing::info!("cancelled: unlinked symlink {}", dir.display()),
                Err(e) => tracing::warn!("cancelled: couldn't unlink {}: {e}", dir.display()),
            }
        } else {
            tracing::warn!("cancelled: refusing to walk symlink {}", dir.display());
        }
        return;
    }
    if !dir_meta.is_dir() {
        return;
    }
    let (Ok(canon_common), Ok(canon_dir)) = (common.canonicalize(), dir.canonicalize()) else {
        tracing::warn!("cancelled: couldn't canonicalize {}", dir.display());
        return;
    };
    if canon_dir == canon_common || canon_dir.parent() != Some(canon_common.as_path()) {
        tracing::warn!("cancelled: refusing {} outside {}", dir.display(), common.display());
        return;
    }
    if fresh {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => tracing::info!("cancelled: removed {}", dir.display()),
            Err(e) => tracing::warn!("cancelled: couldn't remove {}: {e}", dir.display()),
        }
        return;
    }
    // The note of what those files held goes with them.
    depot::resume::Record::forget_parts(dir);
    let mut stack = vec![dir.to_path_buf()];
    let mut freed = 0u64;
    while let Some(d) = stack.pop() {
        let Ok(dm) = std::fs::symlink_metadata(&d) else { continue };
        if local::is_symlink_or_reparse(&dm) || !dm.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(em) = std::fs::symlink_metadata(&path) else { continue };
            if local::is_symlink_or_reparse(&em) {
                continue;
            }
            if em.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "sirpart") {
                freed += em.len();
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    tracing::info!("cancelled: removed {} MB of unfinished files in {}", freed / 1_048_576, dir.display());
}

fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// Check whether the official Steam client has pending/in-progress download
/// files for `app_id` in `library/steamapps` (`downloading/<id>`, `temp/<id>`,
/// or `downloading/state_<id>_*.patch`).
pub fn official_steam_download_pending(library: &Path, app_id: AppId) -> bool {
    let steamapps = library.join("steamapps");
    let dl = steamapps.join("downloading");
    if dl.join(app_id.to_string()).exists() || steamapps.join("temp").join(app_id.to_string()).exists() {
        return true;
    }
    let prefix = format!("state_{app_id}_");
    std::fs::read_dir(dl)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
}

/// Remove stale official Steam download state for `app_id` once SteamInRust
/// has written an up-to-date `appmanifest_<app_id>.acf` (`StateFlags: 4`), so
/// official Steam doesn't think an update is still pending and re-download it.
pub fn clean_official_steam_download_state(library: &Path, app_id: AppId) -> usize {
    let steamapps = library.join("steamapps");
    let dl = steamapps.join("downloading");
    let mut removed = 0;
    let remove_entry = |path: &Path| -> bool {
        let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
        if local::is_symlink_or_reparse(&meta) {
            return false;
        }
        let ok = if meta.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        if let Err(e) = ok {
            tracing::warn!("couldn't remove stale Steam download entry {}: {e}", path.display());
            false
        } else {
            true
        }
    };
    for p in [dl.join(app_id.to_string()), steamapps.join("temp").join(app_id.to_string())] {
        if remove_entry(&p) {
            removed += 1;
        }
    }
    let prefix = format!("state_{app_id}_");
    if let Ok(entries) = std::fs::read_dir(&dl) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) && remove_entry(&e.path()) {
                removed += 1;
            }
        }
    }
    removed
}

#[allow(clippy::too_many_arguments)]
fn write_app_manifest(req: &InstallRequest, app: &OwnedApp, install_dir: &str, depots: &[(u32, u64, u64, Option<AppId>)], size: u64, owner: u64, scripts: &[(u32, String)], shared: &[(u32, AppId)], os: &str) -> std::io::Result<()> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let build = app.branches.iter().find(|b| b.name == req.branch).map(|b| b.build_id).unwrap_or(0);
    let mut installed = vdf::Obj::default();
    for (depot, gid, size, dlc) in depots {
        let mut d = vdf::Obj::default().with("manifest", gid.to_string()).with("size", size.to_string());
        if let Some(dlc) = dlc {
            d = d.with("dlcappid", dlc.to_string());
        }
        installed = installed.with_obj(&depot.to_string(), d);
    }
    let mut user = vdf::Obj::default().with("language", &req.language);
    if req.branch != "public" {
        user = user.with("BetaKey", &req.branch);
    }
    // Another system's version (Windows through Steam Play on a Mac):
    // recorded like Steam does for Proton.
    if os != model::THIS_OS {
        user = user.with("platform_override_source", os).with("platform_override_dest", model::THIS_OS);
    }
    let manifest_path = req.library.join("steamapps").join(format!("appmanifest_{}.acf", app.app_id));
    let old_doc = std::fs::read_to_string(&manifest_path).ok().and_then(|t| vdf::parse(&t).ok());
    let old_state = old_doc.as_ref().and_then(|d| d.obj("AppState"));
    let old_str = |k: &str| old_state.and_then(|s| s.str(k)).map(String::from);
    let mut state = vdf::Obj::default()
        .with("appid", app.app_id.to_string())
        .with("universe", "1");
    if let Some(launcher) = old_str("LauncherPath") {
        state = state.with("LauncherPath", launcher);
    }
    state = state
        .with("name", &app.name)
        .with("StateFlags", "4")
        .with("installdir", install_dir)
        .with("LastUpdated", now.to_string())
        .with("LastPlayed", old_str("LastPlayed").unwrap_or_else(|| "0".into()))
        .with("SizeOnDisk", size.to_string())
        .with("StagingSize", "0")
        .with("buildid", build.to_string())
        .with("LastOwner", owner.to_string())
        .with("DownloadType", "1")
        .with("UpdateResult", "0")
        .with("BytesToDownload", "0")
        .with("BytesDownloaded", "0")
        .with("BytesToStage", "0")
        .with("BytesStaged", "0")
        .with("TargetBuildID", build.to_string())
        .with("AutoUpdateBehavior", old_str("AutoUpdateBehavior").unwrap_or_else(|| "0".into()))
        .with("AllowOtherDownloadsWhileRunning", old_str("AllowOtherDownloadsWhileRunning").unwrap_or_else(|| "0".into()))
        .with("ScheduledAutoUpdate", "0")
        .with_obj("InstalledDepots", installed);
    // Like Steam: the install scripts per depot, and the shared
    // redistributables (depot -> the app they come from).
    if !scripts.is_empty() {
        state = state.with_obj("InstallScripts", scripts.iter().fold(vdf::Obj::default(), |o, (d, rel)| o.with(&d.to_string(), rel)));
    }
    if !shared.is_empty() {
        state = state.with_obj("SharedDepots", shared.iter().fold(vdf::Obj::default(), |o, (d, from)| o.with(&d.to_string(), from.to_string())));
    }
    let state = state.with_obj("UserConfig", user.clone()).with_obj("MountedConfig", user);
    let doc = vdf::Obj::default().with_obj("AppState", state);
    std::fs::write(manifest_path, vdf::write(&doc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_library_can_be_written_before_downloading() {
        let lib = std::env::temp_dir().join(format!("sir-writable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&lib);
        std::fs::create_dir_all(&lib).unwrap();
        let game = lib.join("steamapps").join("common").join("Game");
        // A new library: its folders are made, nothing is left behind.
        assert!(can_install_into(&lib, &game));
        let left: Vec<_> = std::fs::read_dir(lib.join("steamapps")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("common")]);
        // An update writes into the game's own folder.
        std::fs::create_dir_all(&game).unwrap();
        assert!(can_install_into(&lib, &game));
        assert_eq!(std::fs::read_dir(&game).unwrap().count(), 0);
        // A "library" that can't hold folders.
        let file = lib.join("not-a-folder");
        std::fs::write(&file, b"x").unwrap();
        assert!(!can_install_into(&file, &file.join("steamapps").join("common").join("Game")));
        std::fs::remove_dir_all(&lib).unwrap();
    }

    #[test]
    fn looking_at_a_library_creates_nothing() {
        let lib = std::env::temp_dir().join(format!("sir-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&lib);
        std::fs::create_dir_all(&lib).unwrap();
        let game = lib.join("steamapps").join("common").join("Game");
        assert!(could_install_into(&lib, &game));
        assert_eq!(std::fs::read_dir(&lib).unwrap().count(), 0, "no steamapps made, no probe left");
        std::fs::create_dir_all(lib.join("steamapps")).unwrap();
        assert!(could_install_into(&lib, &game));
        assert_eq!(std::fs::read_dir(lib.join("steamapps")).unwrap().count(), 0);
        // A library folder not made yet: it can be, like the download would.
        let new_lib = lib.join("new").join("Library");
        assert!(could_install_into(&new_lib, &new_lib.join("steamapps").join("common").join("Game")));
        assert!(!lib.join("new").exists(), "and it wasn't made");
        std::fs::remove_dir_all(&lib).unwrap();
    }

    /// A real library folder this account can't write to (Windows ACLs
    /// can't be set up portably in a test): run with
    /// `SIR_READ_ONLY_LIBRARY=D:\SteamLibrary cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn refuses_a_read_only_library() {
        let Some(lib) = std::env::var_os("SIR_READ_ONLY_LIBRARY").map(PathBuf::from) else { return };
        assert!(!can_install_into(&lib, &lib.join("steamapps").join("common").join("SirProbeGame")));
        assert!(!could_install_into(&lib, &lib.join("steamapps").join("common").join("SirProbeGame")));
    }

    /// PLA_TOON (891220), as Steam lists it: the Mac version's own depot is
    /// empty and its files come only with the Supporter Edition DLC.
    #[test]
    fn version_sizes_show_an_empty_mac_version() {
        let d = |id, os: &str, arch: &str, dlc: Option<u32>, size| model::DepotInfo { id, os: os.into(), arch: arch.into(), dlc_app: dlc, manifests: vec![("public".into(), 1, size)], ..Default::default() };
        let app = OwnedApp {
            app_id: 891220,
            depots: vec![
                d(891221, "windows", "64", None, 1_260_875_900),
                d(891223, "macos", "", None, 0),
                d(891224, "macos", "", Some(908130), 804_135_830),
                d(891225, "windows", "32", None, 382_680_689),
                d(908130, "", "", Some(908130), 0),
            ],
            ..Default::default()
        };
        let base: HashSet<AppId> = [891220].into();
        assert_eq!(version_size("macos", &app, &base, "public", "english"), 0);
        assert_eq!(version_size("windows", &app, &base, "public", "english"), 1_260_875_900);
        // With the Supporter Edition the Mac version has its files.
        let supporter: HashSet<AppId> = [891220, 908130].into();
        assert_eq!(version_size("macos", &app, &supporter, "public", "english"), 804_135_830);
    }

    #[test]
    fn picks_windows_64bit_language_depots() {
        let d = |id, os: &str, arch: &str, lang: &str, dlc: Option<u32>| model::DepotInfo {
            id,
            os: os.into(),
            arch: arch.into(),
            language: lang.into(),
            dlc_app: dlc,
            manifests: vec![("public".into(), 1, 1)],
            ..Default::default()
        };
        let app = OwnedApp {
            app_id: 10,
            depots: vec![d(11, "windows", "64", "", None), d(12, "windows", "32", "", None), d(13, "linux", "", "", None), d(14, "", "", "german", None), d(15, "windows", "", "", Some(99))],
            ..Default::default()
        };
        let req = InstallRequest { app_id: 10, library: ".".into(), steam_root: ".".into(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto: false, check: false };
        let fresh = HashSet::new();
        let ids: Vec<u32> = pick_depots_for("windows", &app, &HashSet::new(), &req, &fresh).iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![11]);
        let owned: HashSet<u32> = [99].into_iter().collect();
        // A new install gets the owned DLC.
        let ids: Vec<u32> = pick_depots_for("windows", &app, &owned, &req, &fresh).iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![11, 15]);
        // An update of an install without it doesn't add it...
        let installed: HashSet<u32> = [11].into_iter().collect();
        let ids: Vec<u32> = pick_depots_for("windows", &app, &owned, &req, &installed).iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![11]);
        // ...unless the user turned it on.
        let on = InstallRequest { add_dlc: vec![99], ..req.clone() };
        let ids: Vec<u32> = pick_depots_for("windows", &app, &owned, &on, &installed).iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![11, 15]);
        // Installed DLC stays, and goes when turned off.
        let both: HashSet<u32> = [11, 15].into_iter().collect();
        assert_eq!(pick_depots_for("windows", &app, &owned, &req, &both).len(), 2);
        let off = InstallRequest { skip_dlc: vec![99], ..req.clone() };
        assert_eq!(pick_depots_for("windows", &app, &owned, &off, &both).iter().map(|d| d.id).collect::<Vec<_>>(), vec![11]);
        // An update keeps an installed depot in another language, or 32-bit.
        let ru = InstallRequest { language: "russian".into(), ..req.clone() };
        let with_lang: HashSet<u32> = [11, 14].into_iter().collect();
        let ids: Vec<u32> = pick_depots_for("windows", &app, &HashSet::new(), &ru, &with_lang).iter().map(|d| d.id).collect();
        assert!(ids.contains(&14), "kept the installed german depot: {ids:?}");
        let with32: HashSet<u32> = [11, 12].into_iter().collect();
        let ids: Vec<u32> = pick_depots_for("windows", &app, &HashSet::new(), &req, &with32).iter().map(|d| d.id).collect();
        assert!(ids.contains(&12), "kept the installed 32-bit depot: {ids:?}");
    }
}

#[test]
fn picks_mac_depots() {
    let d = |id, os: &str| model::DepotInfo { id, os: os.into(), manifests: vec![("public".into(), 1, 1)], ..Default::default() };
    let app = OwnedApp { app_id: 10, depots: vec![d(11, "windows"), d(12, "macos"), d(13, ""), d(14, "windows,macos")], ..Default::default() };
    let req = InstallRequest { app_id: 10, library: ".".into(), steam_root: ".".into(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto: false, check: false };
    let ids: Vec<u32> = pick_depots_for("macos", &app, &HashSet::new(), &req, &HashSet::new()).iter().map(|d| d.id).collect();
    assert_eq!(ids, vec![12, 13, 14]);
}

#[cfg(test)]
mod cancel_tests {
    use super::*;

    #[test]
    fn cancel_removes_only_unfinished_files() {
        let lib = std::env::temp_dir().join(format!("sir-cancel-{}", std::process::id()));
        let game = lib.join("steamapps").join("common").join("Game");
        std::fs::create_dir_all(game.join("data")).unwrap();
        std::fs::write(game.join("game.exe"), b"done").unwrap();
        std::fs::write(game.join("data").join("big.pak.sirpart"), b"half").unwrap();
        std::fs::write(game.join(".sirresume"), b"sirresume 1\n").unwrap();
        let req = InstallRequest { app_id: 1, library: lib.clone(), steam_root: lib.clone(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto: false, check: false };
        // An update: the finished file stays, the unfinished one goes.
        remove_unfinished(&req, &game, false);
        assert!(game.join("game.exe").exists());
        assert!(!game.join("data").join("big.pak.sirpart").exists());
        assert!(!game.join(".sirresume").exists());
        // A new install: the whole folder goes.
        remove_unfinished(&req, &game, true);
        assert!(!game.exists());
        // Never outside steamapps/common.
        let other = lib.join("elsewhere");
        std::fs::create_dir_all(&other).unwrap();
        remove_unfinished(&req, &other, true);
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(lib);
    }

    /// A chunk of `n`s.
    fn chunk(n: u8, offset: u64) -> depot::manifest::Chunk {
        use sha1::Digest;
        depot::manifest::Chunk { sha: sha1::Sha1::digest([n; 100]).to_vec(), offset, size: 100, compressed: 100 }
    }

    /// One version of a game: `big.pak`, made of these chunks.
    fn version(chunks: &[u8]) -> depot::Manifest {
        use sha1::Digest;
        let data: Vec<u8> = chunks.iter().flat_map(|&n| [n; 100]).collect();
        let file = depot::manifest::FileEntry {
            name: "big.pak".into(),
            size: data.len() as u64,
            sha: sha1::Sha1::digest(&data).to_vec(),
            chunks: chunks.iter().enumerate().map(|(i, &n)| chunk(n, i as u64 * 100)).collect(),
            directory: false,
            executable: false,
            install_script: false,
            link: None,
        };
        depot::Manifest { files: vec![file], ..Default::default() }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_update_cancelled_halfway_is_taken_back_or_stays_unplayable() {
        for (journal, flags) in [(true, "4"), (true, "6"), (false, "4")] {
            let lib = std::env::temp_dir().join(format!("sir-halfway-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&lib);
            let game = lib.join("steamapps").join("common").join("Game");
            std::fs::create_dir_all(&game).unwrap();
            let acf = lib.join("steamapps").join("appmanifest_9.acf");
            std::fs::write(&acf, format!("\"AppState\" {{ \"name\" \"A \\\"Game\\\"\" \"StateFlags\" \"{flags}\" \"InstalledDepots\" {{ \"8\" {{ \"manifest\" \"1\" }} }} }}")).unwrap();
            let before = vdf::parse(&std::fs::read_to_string(&acf).unwrap()).unwrap();
            let app = OwnedApp { app_id: 9, name: "Game".into(), ..Default::default() };
            let req = InstallRequest { app_id: 9, library: lib.clone(), steam_root: lib.clone(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto: false, check: false };
            let old: Vec<u8> = (0..10).flat_map(|n| [n; 100]).collect();
            std::fs::write(game.join("big.pak"), &old).unwrap();

            // Chunks 0 and 9 swap places, chunk 50 can't be downloaded.
            set_updating(&req, true).unwrap();
            assert!(!half_updated(9, &game), "nothing has changed yet");
            let how = depot::Patching { in_place: true, journal, installed_at: Some(u64::MAX - 2), ..Default::default() };
            let job = depot::DepotJob { depot: 8, manifest: version(&[9, 1, 2, 3, 4, 5, 6, 7, 50, 0]), key: vec![], old: Some(version(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9])) };
            assert!(depot::update(Arc::new(depot::Cdn::new(vec![])), &game, vec![job], how, Default::default()).await.is_err());
            assert_ne!(std::fs::read(game.join("big.pak")).unwrap(), old);
            assert!(half_updated(9, &game), "a mix of two versions must not start");

            // Cancelled, or taken off the queue after a restart.
            discard(&req, &app);
            assert_eq!(std::fs::read(game.join("big.pak")).unwrap() == old, journal);
            assert_eq!(half_updated(9, &game), !journal);
            assert_eq!(game.join(".sirresume").exists(), !journal);
            assert!(!game.join(".sirjournal").exists());
            if journal {
                // Its app manifest is as it was, too.
                assert_eq!(vdf::parse(&std::fs::read_to_string(&acf).unwrap()).unwrap(), before);
            }

            // The official client updated the game: ours no longer counts.
            std::fs::write(&acf, "\"AppState\" { \"StateFlags\" \"4\" \"InstalledDepots\" { \"8\" { \"manifest\" \"3\" } } }").unwrap();
            std::fs::write(game.join("big.pak"), b"newer").unwrap();
            assert!(!half_updated(9, &game));
            discard(&req, &app);
            assert_eq!(std::fs::read(game.join("big.pak")).unwrap(), b"newer");
            assert!(!game.join(".sirresume").exists());
            let _ = std::fs::remove_dir_all(&lib);
        }
    }

    #[test]
    fn target_os_keeps_the_installed_version() {
        let lib = std::env::temp_dir().join(format!("sir-target-os-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&lib);
        std::fs::create_dir_all(lib.join("steamapps")).unwrap();
        let mut req = InstallRequest { app_id: 5, library: lib.clone(), steam_root: lib.clone(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto: false, check: false };
        // A new install: what the request asks for, else this system's.
        assert_eq!(target_os(&req), model::THIS_OS);
        req.os = "windows".into();
        assert_eq!(target_os(&req), "windows");
        // Installed natively: an update stays native whatever it asks.
        let acf = lib.join("steamapps").join("appmanifest_5.acf");
        std::fs::write(&acf, "\"AppState\" { \"InstalledDepots\" { \"6\" { \"manifest\" \"1\" } } }").unwrap();
        assert_eq!(target_os(&req), model::THIS_OS);
        // Installed as the Windows version: updates keep it.
        req.os.clear();
        std::fs::write(&acf, "\"AppState\" { \"InstalledDepots\" { \"6\" { \"manifest\" \"1\" } } \"UserConfig\" { \"platform_override_source\" \"windows\" } }").unwrap();
        assert_eq!(target_os(&req), "windows");
        let _ = std::fs::remove_dir_all(&lib);
    }

    #[test]
    fn manifest_records_another_systems_version() {
        let lib = std::env::temp_dir().join(format!("sir-override-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&lib);
        std::fs::create_dir_all(lib.join("steamapps")).unwrap();
        let req = InstallRequest { app_id: 8, library: lib.clone(), steam_root: lib.clone(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: "windows".into(), auto: false, check: false };
        let app = OwnedApp { app_id: 8, name: "G".into(), ..Default::default() };
        let other = if model::THIS_OS == "macos" { "windows" } else { "macos" };
        write_app_manifest(&req, &app, "G", &[(9, 1, 1, None)], 1, 0, &[], &[], other).unwrap();
        let doc = vdf::parse(&std::fs::read_to_string(lib.join("steamapps").join("appmanifest_8.acf")).unwrap()).unwrap();
        let user = doc.path(&["AppState", "UserConfig"]).unwrap();
        assert_eq!(user.str("platform_override_source"), Some(other));
        assert_eq!(user.str("platform_override_dest"), Some(model::THIS_OS));
        write_app_manifest(&req, &app, "G", &[(9, 1, 1, None)], 1, 0, &[], &[], model::THIS_OS).unwrap();
        let doc = vdf::parse(&std::fs::read_to_string(lib.join("steamapps").join("appmanifest_8.acf")).unwrap()).unwrap();
        assert_eq!(doc.path(&["AppState", "UserConfig"]).unwrap().str("platform_override_source"), None);
        let _ = std::fs::remove_dir_all(&lib);
    }

    #[test]
    fn remove_unfinished_rejects_dotdot_and_unlinks_only_symlink() {
        let lib = std::env::temp_dir().join(format!("sir-cancel-sec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&lib);
        let apps = lib.join("steamapps");
        let common = apps.join("common");
        let compat = apps.join("compatdata");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::create_dir_all(&compat).unwrap();
        let keep = compat.join("keep.sirpart");
        std::fs::write(&keep, b"keep").unwrap();

        let req = InstallRequest {
            app_id: 1,
            library: lib.clone(),
            steam_root: lib.clone(),
            branch: "public".into(),
            language: "english".into(),
            skip_dlc: vec![],
            add_dlc: vec![],
            os: String::new(),
            auto: false,
            check: false,
        };

        for bad_dir in [common.join(".."), common.join("."), common.join("sub").join("..")] {
            remove_unfinished(&req, &bad_dir, true);
            remove_unfinished(&req, &bad_dir, false);
            assert!(keep.exists(), "remove_unfinished deleted outside common via {bad_dir:?}!");
            assert!(common.exists(), "remove_unfinished deleted common via {bad_dir:?}!");
        }

        #[cfg(unix)]
        {
            let outside = std::env::temp_dir().join(format!("sir-cancel-ext-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&outside);
            std::fs::create_dir_all(&outside).unwrap();
            let ext_part = outside.join("ext.sirpart");
            let ext_file = outside.join("ext.exe");
            std::fs::write(&ext_part, b"part").unwrap();
            std::fs::write(&ext_file, b"exe").unwrap();
            let sym = common.join("SymGame");
            std::os::unix::fs::symlink(&outside, &sym).unwrap();

            remove_unfinished(&req, &sym, false);
            assert!(ext_part.exists(), "remove_unfinished(fresh=false) walked into symlink!");
            assert!(ext_file.exists());

            remove_unfinished(&req, &sym, true);
            assert!(ext_part.exists(), "remove_unfinished(fresh=true) recursed into symlink target!");
            assert!(ext_file.exists(), "remove_unfinished(fresh=true) deleted symlink target!");
            assert!(std::fs::symlink_metadata(&sym).is_err(), "symlink itself was not unlinked!");
            let _ = std::fs::remove_dir_all(&outside);
        }

        let _ = std::fs::remove_dir_all(&lib);
    }

    #[test]
    fn cancelling_a_queued_download_cleans_up_after_a_restart() {
        let lib = std::env::temp_dir().join(format!("sir-discard-{}", std::process::id()));
        let game = lib.join("steamapps").join("common").join("Game");
        let app = OwnedApp { app_id: 7, name: "Game".into(), ..Default::default() };
        let req = InstallRequest { app_id: 7, library: lib.clone(), steam_root: lib.clone(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto: false, check: false };
        let leave = |game: &Path| {
            std::fs::create_dir_all(game).unwrap();
            std::fs::write(game.join("done.pak"), b"done").unwrap();
            std::fs::write(game.join("big.pak.sirpart"), b"half").unwrap();
            std::fs::write(game.join(".sirresume"), b"sirresume 1\n").unwrap();
        };
        // A new install left by the last session: the whole folder goes.
        leave(&game);
        std::fs::write(game.join(NEW_INSTALL), b"").unwrap();
        assert!(is_new_install(&[], &game));
        discard(&req, &app);
        assert!(!game.exists());
        // An update of an installed game: only the unfinished parts go.
        leave(&game);
        std::fs::write(lib.join("steamapps").join("appmanifest_7.acf"), "\"AppState\" { \"InstalledDepots\" { \"8\" { \"manifest\" \"1\" } } }").unwrap();
        discard(&req, &app);
        assert!(game.join("done.pak").exists());
        assert!(!game.join("big.pak.sirpart").exists() && !game.join(".sirresume").exists());
        // A folder we didn't create is never treated as a new install.
        std::fs::remove_file(lib.join("steamapps").join("appmanifest_7.acf")).unwrap();
        assert!(!is_new_install(&[], &game));
        let _ = std::fs::remove_dir_all(lib);
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn dropped_and_added_cleanup_rejects_traversal() {
        let root = std::env::temp_dir().join(format!("sir-dl-aur02-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("steamapps").join("common").join("Game");
        let cache = root.join("depotcache");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let victim = root.join("steamapps").join("common").join("victim.txt");
        std::fs::write(&victim, b"precious").unwrap();
        std::fs::write(game.join("dlc.pak"), b"dlc").unwrap();

        let bad_manifest = depot::Manifest {
            depot: 77,
            gid: 1,
            files: vec![
                depot::manifest::FileEntry {
                    name: "../victim.txt".into(),
                    size: 8,
                    sha: vec![0; 20],
                    chunks: vec![],
                    directory: false,
                    executable: false,
                    install_script: false,
                    link: None,
                },
                depot::manifest::FileEntry {
                    name: "dlc.pak".into(),
                    size: 3,
                    sha: vec![0; 20],
                    chunks: vec![],
                    directory: false,
                    executable: false,
                    install_script: false,
                    link: None,
                },
            ],
            ..Default::default()
        };
        std::fs::write(cache.join("77_1.manifest"), bad_manifest.to_bytes()).unwrap();
        let req = InstallRequest {
            app_id: 1,
            library: root.clone(),
            steam_root: root.clone(),
            branch: "public".into(),
            language: "english".into(),
            skip_dlc: vec![],
            add_dlc: vec![],
            os: String::new(),
            auto: false,
            check: false,
        };
        remove_dropped(&req, &game, &[(77, 1)], &[]);
        assert!(victim.exists(), "remove_dropped deleted outside install dir!");
        assert!(!game.join("dlc.pak").exists());

        std::fs::write(game.join("dlc.pak"), b"dlc").unwrap();
        remove_added(&req, &game, &[&bad_manifest], &[]);
        assert!(victim.exists(), "remove_added deleted outside install dir!");
        assert!(!game.join("dlc.pak").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_folder_name_rejects_traversal() {
        let mut bad_names = vec!["..", ".", "../evil", "a/b", r"a\b"];
        // Only Windows can't hold these (fine as Mac and Linux folders).
        if cfg!(windows) {
            bad_names.extend(["CON", "evil."]);
        }
        for bad in bad_names {
            let app = OwnedApp { app_id: 1, install_dir: bad.into(), name: "Game".into(), ..Default::default() };
            assert!(install_folder_name(&app).is_err(), "expected {bad:?} rejected");
        }
    }
}

#[cfg(test)]
mod update_hours_tests {
    use super::*;

    #[test]
    fn the_hours_can_go_past_midnight() {
        let open = |hours| (0..24).filter(|h| in_hours(hours, *h)).collect::<Vec<u8>>();
        assert_eq!(open(Some((1, 7))), [1, 2, 3, 4, 5, 6]);
        assert_eq!(open(Some((22, 2))), [0, 1, 22, 23]);
        assert_eq!(open(Some((5, 5))).len(), 24);
        assert_eq!(open(None).len(), 24);
    }

    #[test]
    fn automatic_updates_wait_and_the_players_downloads_dont() {
        let req = |app_id, auto| InstallRequest { app_id, library: PathBuf::new(), steam_root: PathBuf::new(), branch: String::new(), language: String::new(), skip_dlc: vec![], add_dlc: vec![], os: String::new(), auto, check: false };
        let mut q: std::collections::VecDeque<_> = [req(1, true), req(2, false), req(3, true)].into();
        assert_eq!(take_next(&mut q, false).map(|r| r.app_id), Some(2));
        assert!(take_next(&mut q, false).is_none());
        assert_eq!(q.iter().map(|r| r.app_id).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(take_next(&mut q, true).map(|r| r.app_id), Some(1));
        // A queue saved by an older version has no `auto`.
        let mut old = serde_json::to_value(req(4, true)).unwrap();
        old.as_object_mut().unwrap().remove("auto");
        assert!(!serde_json::from_value::<InstallRequest>(old).unwrap().auto);
    }

    #[test]
    fn detects_and_cleans_only_this_apps_official_steam_download_state() {
        let root = std::env::temp_dir().join(format!("sir-steam-dl-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dl = root.join("steamapps").join("downloading");
        let tmp = root.join("steamapps").join("temp");
        std::fs::create_dir_all(dl.join("236390")).unwrap();
        std::fs::create_dir_all(dl.join("999")).unwrap();
        std::fs::create_dir_all(tmp.join("236390")).unwrap();
        std::fs::create_dir_all(tmp.join("999")).unwrap();
        std::fs::write(dl.join("state_236390_236391.patch"), b"patch").unwrap();
        std::fs::write(dl.join("state_236390_236394.patch"), b"patch").unwrap();
        std::fs::write(dl.join("state_999_1000.patch"), b"other").unwrap();

        assert!(official_steam_download_pending(&root, 236390));
        assert!(official_steam_download_pending(&root, 999));
        assert!(!official_steam_download_pending(&root, 12345));

        let removed = clean_official_steam_download_state(&root, 236390);
        assert_eq!(removed, 4);
        assert!(!official_steam_download_pending(&root, 236390));
        assert!(official_steam_download_pending(&root, 999));
        assert!(dl.join("state_999_1000.patch").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_app_manifest_matches_official_steam_up_to_date_fields() {
        let root = std::env::temp_dir().join(format!("sir-steam-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sa = root.join("steamapps");
        std::fs::create_dir_all(&sa).unwrap();
        let acf = sa.join("appmanifest_236390.acf");
        std::fs::write(
            &acf,
            "\"AppState\"\n{\n\t\"LauncherPath\"\t\t\"C:\\\\Steam\\\\steam.exe\"\n\t\"LastPlayed\"\t\t\"1700000000\"\n\t\"AutoUpdateBehavior\"\t\t\"2\"\n\t\"TargetBuildID\"\t\t\"111\"\n\t\"ScheduledAutoUpdate\"\t\t\"1700000999\"\n\t\"StateFlags\"\t\t\"1030\"\n}\n",
        ).unwrap();
        let req = InstallRequest { app_id: 236390, library: root.clone(), steam_root: root.clone(), branch: "public".into(), language: "english".into(), skip_dlc: vec![], add_dlc: vec![], os: model::THIS_OS.into(), auto: false, check: false };
        let app = OwnedApp { app_id: 236390, name: "War Thunder".into(), branches: vec![model::Branch { name: "public".into(), build_id: 27648199, ..Default::default() }], ..Default::default() };
        write_app_manifest(&req, &app, "War Thunder", &[(236391, 42, 100, None)], 100, 7656, &[], &[], model::THIS_OS).unwrap();
        let parsed = vdf::parse(&std::fs::read_to_string(&acf).unwrap()).unwrap();
        let st = parsed.obj("AppState").unwrap();
        assert_eq!(st.str("StateFlags"), Some("4"));
        assert_eq!(st.str("buildid"), Some("27648199"));
        assert_eq!(st.str("TargetBuildID"), Some("27648199"));
        assert_eq!(st.str("ScheduledAutoUpdate"), Some("0"));
        assert_eq!(st.str("UpdateResult"), Some("0"));
        assert_eq!(st.str("StagingSize"), Some("0"));
        assert_eq!(st.str("BytesToDownload"), Some("0"));
        assert_eq!(st.str("BytesDownloaded"), Some("0"));
        assert_eq!(st.str("BytesToStage"), Some("0"));
        assert_eq!(st.str("BytesStaged"), Some("0"));
        assert_eq!(st.str("LastPlayed"), Some("1700000000"));
        assert_eq!(st.str("AutoUpdateBehavior"), Some("2"));
        assert_eq!(st.str("LauncherPath"), Some("C:\\Steam\\steam.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
