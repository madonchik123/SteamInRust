//! A disk cache for every picture the app shows (store art, library art,
//! avatars, item icons, screenshots).
//!
//! It's an egui bytes loader registered in front of the normal HTTP one, so
//! all existing image code uses it without changes. A picture is downloaded
//! once, then read from disk on later starts (and offline). After a few days
//! it's revalidated in the background (ETag / Last-Modified) while the saved
//! copy keeps showing. Downloads run a few at a time, newest request first
//! (what's on screen now, not what was scrolled past), the folder is capped,
//! and the oldest pictures go first.

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Pictures older than this are checked again (in the background).
const FRESH_FOR: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// Cache size limit; trimmed back to 80% of it, oldest first.
const MAX_BYTES: u64 = 512 * 1024 * 1024;
/// Downloads at once. HTTP/2 carries them over a few connections, so this
/// is far below what makes Steam's CDN drop connections.
const PARALLEL: usize = 16;

#[derive(Clone)]
enum Entry {
    /// Request generation, pass number, and time when this pending request was last asked for.
    Pending { token: u64, pass: u64, asked: Instant },
    /// The bytes, their type, and when they were last asked for.
    Ready(Bytes, Option<String>, Instant),
    /// The error, and when. Errors starting with [`ui::widgets::GONE`] are
    /// final (the picture doesn't exist); others are asked again later.
    Failed(String, Instant),
}

/// A pending download is cancelled if the UI moved on several passes and this
/// much time elapsed without asking for it again (scrolled past). Checking both
/// avoids ever cancelling a visible image while the app sits idle.
const STALE_PENDING: Duration = Duration::from_millis(400);
const STALE_PASSES: u64 = 4;

/// Downloaded bytes nobody asked for in this long are dropped (the file is
/// on disk). A picture that finished downloading after you'd left its page
/// was otherwise kept until the app closed: a big store screenshot is 1–2 MB.
const UNCLAIMED_FOR: Duration = Duration::from_secs(20);

/// A failed download is tried again when it's asked for this long after.
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// Attempts per download for a dropped connection, a timeout or a busy server.
const ATTEMPTS: u32 = 3;

/// Whether a reply means the picture isn't there (no point asking again).
fn final_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 400 | 401 | 403 | 404 | 410 | 451)
}

/// Whether bytes look like a picture the app can show (JPEG, PNG, GIF,
/// WebP, AVIF, BMP, ICO or SVG), so a broken file is fetched again.
fn looks_like_picture(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"\x89PNG")
        || b.starts_with(b"GIF8")
        || (b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP")
        || crate::avif::is_avif(b)
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || std::str::from_utf8(&b[..b.len().min(512)]).is_ok_and(|s| s.contains("<svg"))
}

#[derive(Serialize, Deserialize, Default)]
struct Meta {
    mime: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
}

pub struct ImageCache {
    dir: PathBuf,
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    slots: Arc<Gate>,
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    pass: Arc<AtomicU64>,
    next_gen: AtomicU64,
    swept: Mutex<Instant>,
}

/// Lets `n` downloads run at once; the others wait, and a freed slot goes to
/// the one that asked most recently. Pictures are asked for as they're drawn,
/// so after scrolling, what's on screen loads before what scrolled past.
struct Gate {
    state: Mutex<(usize, Vec<tokio::sync::oneshot::Sender<()>>)>,
}

struct Slot(Arc<Gate>);

impl Gate {
    fn new(n: usize) -> Arc<Gate> {
        Arc::new(Gate { state: Mutex::new((n, Vec::new())) })
    }

    async fn acquire(self: &Arc<Self>) -> Slot {
        let rx = {
            let mut s = self.state.lock().unwrap();
            if s.0 > 0 {
                s.0 -= 1;
                return Slot(self.clone());
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            s.1.push(tx);
            rx
        };
        let _ = rx.await;
        Slot(self.clone())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut s = self.0.state.lock().unwrap();
        // Hand the slot to the newest waiter still there.
        while let Some(tx) = s.1.pop() {
            if tx.send(()).is_ok() {
                return;
            }
        }
        s.0 += 1;
    }
}

/// egui keeps a decoded copy of every picture (4 bytes a pixel) after it's on
/// the graphics card, where it's never used again; that was ~30 MB on the
/// library alone. Drop those copies every few seconds. Only still images:
/// animated GIF and WebP decode their frames from it as they play.
pub fn trim_decoded(ctx: &egui::Context) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|l| l.elapsed() < Duration::from_secs(5)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    for loader in ctx.loaders().image.lock().iter() {
        let ours = loader.id().ends_with("ImageCrateLoader") || loader.id().ends_with("SizedLoader");
        if ours && loader.byte_size() > 4 * 1024 * 1024 && !loader.has_pending() {
            loader.forget_all();
        }
    }
}

/// Where pictures are kept: `<cache dir>/images`.
pub fn dir() -> PathBuf {
    // `STEAMINRUST_IMAGE_CACHE`: another folder (tests with an empty cache).
    if let Some(d) = std::env::var_os("STEAMINRUST_IMAGE_CACHE") {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("dev", "SteamInRust", "SteamInRust").map(|d| d.cache_dir().join("images")).unwrap_or_else(|| PathBuf::from("cache/images"))
}

/// Total size of the saved pictures.
pub fn size() -> u64 {
    std::fs::read_dir(dir()).map(|r| r.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

/// Delete every saved picture (Settings → Storage).
pub fn clear(ctx: &egui::Context) {
    let _ = std::fs::remove_dir_all(dir());
    ctx.forget_all_images();
}

impl ImageCache {
    pub fn install(ctx: &egui::Context, rt: tokio::runtime::Handle) {
        let dir = dir();
        let _ = std::fs::create_dir_all(&dir);
        let http = build_http_client();
        // Keep the folder under its limit (in the background, at start).
        let trim_dir = dir.clone();
        rt.spawn_blocking(move || trim(&trim_dir));
        let pass = Arc::new(AtomicU64::new(0));
        ctx.add_bytes_loader(Arc::new(Self { dir, rt, http, slots: Gate::new(PARALLEL), entries: Default::default(), pass: pass.clone(), next_gen: AtomicU64::new(1), swept: Mutex::new(Instant::now()) }));
        // Still pictures decoded at the size they're drawn at (sized_images.rs).
        crate::sized_images::SizedLoader::install_with_pass(ctx, pass);
        // Pictures on the graphics card, freed when no longer drawn.
        crate::texture_cache::TextureCache::install(ctx);
    }

    fn key(uri: &str) -> String {
        Sha256::digest(uri.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
    }
}

fn read_meta(path: &PathBuf) -> Meta {
    std::fs::read_to_string(path.with_extension("json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn age(path: &PathBuf) -> Option<Duration> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok())
}

impl BytesLoader for ImageCache {
    fn id(&self) -> &str {
        egui::generate_loader_id!(ImageCache)
    }

    fn load(&self, ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !(uri.starts_with("https://") || uri.starts_with("http://")) {
            return Err(LoadError::NotSupported);
        }
        if let Err(err) = validate_image_url(uri) {
            return Err(LoadError::Loading(format!("{}{err}", ui::widgets::GONE)));
        }
        let now_pass = self.pass.load(Ordering::Relaxed);
        let now = Instant::now();
        let found = {
            let mut entries = self.entries.lock().unwrap();
            match entries.get_mut(uri) {
                Some(Entry::Pending { pass: p, asked, .. }) => {
                    *p = now_pass;
                    *asked = now;
                }
                Some(Entry::Ready(_, _, asked)) => *asked = now,
                _ => {}
            }
            entries.get(uri).cloned()
        };
        match found {
            Some(Entry::Pending { .. }) => return Ok(BytesPoll::Pending { size: None }),
            Some(Entry::Ready(bytes, mime, _)) => return Ok(BytesPoll::Ready { size: None, bytes, mime }),
            // A hiccup: asked for again a little later, it's tried again.
            Some(Entry::Failed(err, at)) if err.starts_with(ui::widgets::GONE) || at.elapsed() < RETRY_AFTER => return Err(LoadError::Loading(err)),
            _ => {}
        }
        let my_gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        self.entries.lock().unwrap().insert(uri.to_string(), Entry::Pending { token: my_gen, pass: now_pass, asked: now });
        let (uri, ctx) = (uri.to_string(), ctx.clone());
        let path = self.dir.join(Self::key(&uri));
        let (http, slots, entries, pass) = (self.http.clone(), self.slots.clone(), self.entries.clone(), self.pass.clone());
        self.rt.spawn(async move {
            let done = |e: Entry, is_revalidation: bool| {
                if let Entry::Failed(err, _) = &e {
                    // Expected 404/gone responses from fallback probes (e.g. legacy library_600x900.jpg) stay at debug level.
                    if err.starts_with(ui::widgets::GONE) {
                        tracing::debug!("picture {uri}: {err}");
                    } else {
                        static WARNED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                        if WARNED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 20 {
                            tracing::warn!("picture {uri}: {err}");
                        } else {
                            tracing::debug!("picture {uri}: {err}");
                        }
                    }
                }
                if commit_if_owner(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed), e) {
                    ctx.request_repaint();
                }
            };
            let failed = |err: String| Entry::Failed(err, Instant::now());
            // 1. A saved copy shows right away (even if it's old, or offline).
            // One that isn't a picture (cut short, or an error page) is fetched again.
            let saved = std::fs::read(&path).ok().filter(|b| looks_like_picture(b));
            let meta = read_meta(&path);
            let is_revalidation = saved.is_some();
            if let Some(bytes) = &saved {
                done(Entry::Ready(Bytes::from(bytes.clone()), meta.mime.clone(), Instant::now()), false);
                if age(&path).is_some_and(|a| a < FRESH_FOR) {
                    // Touch-free: fresh enough, nothing else to do.
                    return;
                }
            }
            // Bail out if the user already scrolled past (or a newer request replaced us).
            if cancel_if_stale(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed)) {
                return;
            }
            // 2. Download, or revalidate an old copy.
            let mut slot = Some(slots.acquire().await);
            if cancel_if_stale(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed)) {
                return;
            }
            let request = || {
                let mut req = http.get(&uri);
                if saved.is_some() {
                    if let Some(etag) = &meta.etag {
                        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
                    }
                    if let Some(lm) = &meta.last_modified {
                        req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm);
                    }
                }
                req.send()
            };
            // Try again after a dropped or stalled connection or a busy
            // server, with a pause (without holding a download slot).
            let mut attempt = 1;
            let sent = loop {
                if cancel_if_stale(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed)) {
                    return;
                }
                let r = request().await;
                if cancel_if_stale(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed)) {
                    return;
                }
                let again = match &r {
                    Err(e) => e.is_timeout() || e.is_connect() || e.is_request() || e.is_body(),
                    Ok(resp) => resp.status().is_server_error() || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS,
                };
                if !again || attempt >= ATTEMPTS {
                    break r;
                }
                drop(slot.take());
                tokio::time::sleep(Duration::from_millis(700 * 2u64.pow(attempt))).await;
                if cancel_if_stale(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed)) {
                    return;
                }
                slot = Some(slots.acquire().await);
                attempt += 1;
            };
            if let Ok(resp) = &sent {
                // Through a local proxy (spoofDPI, Clash, …) the TCP peer is the
                // proxy, not the public CDN. Direct connections are already
                // guarded by URL validation and PublicDnsResolver.
                if let Some(addr) = resp.remote_addr().filter(|a| !is_public_ip(a.ip())) {
                    tracing::debug!("picture {uri}: response came through non-public peer {}", addr.ip());
                }
            }
            match sent {
                Ok(resp) if resp.status() == reqwest::StatusCode::NOT_MODIFIED => {
                    // Still current: mark it fresh again.
                    if let Ok(f) = std::fs::File::options().append(true).open(&path) {
                        let _ = f.set_modified(SystemTime::now());
                    }
                }
                Ok(resp) if resp.status().is_success() => {
                    if cancel_if_stale(&entries, &uri, my_gen, is_revalidation, pass.load(Ordering::Relaxed)) {
                        return;
                    }
                    let header = |name| resp.headers().get(name).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok()).map(String::from);
                    let meta = Meta { mime: header(reqwest::header::CONTENT_TYPE), etag: header(reqwest::header::ETAG), last_modified: header(reqwest::header::LAST_MODIFIED) };
                    match read_image_bytes(resp).await {
                        Ok(bytes) => {
                            let tmp = path.with_extension("part");
                            if std::fs::write(&tmp, &bytes).is_ok() {
                                let _ = std::fs::rename(&tmp, &path);
                                let _ = std::fs::write(path.with_extension("json"), serde_json::to_string(&meta).unwrap_or_default());
                            }
                            done(Entry::Ready(Bytes::from(bytes), meta.mime, Instant::now()), is_revalidation);
                        }
                        Err(e) if saved.is_none() => done(failed(e), false),
                        Err(_) => {}
                    }
                }
                Ok(resp) if saved.is_none() => {
                    let gone = if final_status(resp.status()) { ui::widgets::GONE } else { "" };
                    done(failed(format!("{gone}HTTP {}", resp.status())), false);
                }
                Err(e) if saved.is_none() => done(failed(e.to_string()), false),
                // Offline or the server hiccuped: keep showing the saved copy.
                _ => {}
            }
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.entries.lock().unwrap().remove(uri);
    }

    fn forget_all(&self) {
        self.entries.lock().unwrap().clear();
    }

    fn end_pass(&self, _pass: u64) {
        self.pass.fetch_add(1, Ordering::Relaxed);
        let mut swept = self.swept.lock().unwrap();
        if swept.elapsed() < Duration::from_secs(5) {
            return;
        }
        *swept = Instant::now();
        drop_unclaimed(&mut self.entries.lock().unwrap(), UNCLAIMED_FOR);
    }

    fn byte_size(&self) -> usize {
        self.entries.lock().unwrap().values().map(|e| if let Entry::Ready(b, ..) = e { b.len() } else { 0 }).sum()
    }
}

/// Commit `e` only if this request still owns the entry. Returns `true`
/// when a repaint should be requested.
fn commit_if_owner(
    entries: &Mutex<HashMap<String, Entry>>,
    uri: &str,
    my_gen: u64,
    is_revalidation: bool,
    now_pass: u64,
    e: Entry,
) -> bool {
    let mut map = entries.lock().unwrap();
    if is_revalidation {
        let Some(Entry::Ready(_, _, asked)) = map.get(uri) else {
            return false;
        };
        let repaint = asked.elapsed() <= STALE_PENDING;
        map.insert(uri.to_string(), e);
        return repaint;
    }
    let Some(Entry::Pending { token: g, pass: p, asked }) = map.get(uri) else {
        return false;
    };
    if *g != my_gen {
        return false;
    }
    let repaint = !(now_pass.saturating_sub(*p) >= STALE_PASSES && asked.elapsed() > STALE_PENDING);
    map.insert(uri.to_string(), e);
    repaint
}

/// Remove a stale pending entry owned by `my_gen` so scrolling back later
/// re-requests it, and return `true` when the download/revalidation should stop.
fn cancel_if_stale(
    entries: &Mutex<HashMap<String, Entry>>,
    uri: &str,
    my_gen: u64,
    is_revalidation: bool,
    now_pass: u64,
) -> bool {
    let mut map = entries.lock().unwrap();
    if is_revalidation {
        return match map.get(uri) {
            Some(Entry::Ready(_, _, asked)) => asked.elapsed() > STALE_PENDING,
            _ => true,
        };
    }
    match map.get(uri) {
        Some(Entry::Pending { token: g, pass: p, asked }) if *g == my_gen => {
            if now_pass.saturating_sub(*p) >= STALE_PASSES && asked.elapsed() > STALE_PENDING {
                map.remove(uri);
                true
            } else {
                false
            }
        }
        _ => true,
    }
}

/// Drop downloaded bytes nobody asked for in `after`.
fn drop_unclaimed(entries: &mut HashMap<String, Entry>, after: Duration) {
    entries.retain(|_, e| !matches!(e, Entry::Ready(_, _, asked) if asked.elapsed() > after));
}

/// Delete the oldest pictures until the folder is under 80% of the limit.
fn trim(dir: &PathBuf) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = read
        .flatten()
        .filter(|e| e.path().extension().is_none())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= MAX_BYTES / 10 * 8 {
            break;
        }
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("json"));
        total = total.saturating_sub(len);
    }
}

#[cfg(test)]
mod unclaimed_tests {
    use super::*;

    #[test]
    fn bytes_nobody_asks_for_are_dropped() {
        let mut entries = HashMap::new();
        let old = std::time::Instant::now() - Duration::from_secs(60);
        entries.insert("https://x/late.jpg".to_string(), Entry::Ready(Bytes::from(vec![0u8; 1024]), None, old));
        entries.insert("https://x/fresh.jpg".to_string(), Entry::Ready(Bytes::from(vec![0u8; 1024]), None, std::time::Instant::now()));
        entries.insert("https://x/loading.jpg".to_string(), Entry::Pending { token: 1, pass: 0, asked: std::time::Instant::now() });
        drop_unclaimed(&mut entries, UNCLAIMED_FOR);
        let mut left: Vec<&String> = entries.keys().collect();
        left.sort();
        assert_eq!(left, ["https://x/fresh.jpg", "https://x/loading.jpg"]);
    }

    #[test]
    fn stale_pending_is_cancelled_only_after_new_passes_and_delay() {
        let entries = Mutex::new(HashMap::new());
        let old = Instant::now() - Duration::from_secs(1);
        entries.lock().unwrap().insert("https://x/idle.jpg".to_string(), Entry::Pending { token: 1, pass: 10, asked: old });
        entries.lock().unwrap().insert("https://x/scrolled.jpg".to_string(), Entry::Pending { token: 2, pass: 10, asked: old });
        entries.lock().unwrap().insert("https://x/fresh.jpg".to_string(), Entry::Pending { token: 3, pass: 14, asked: Instant::now() });
        // App idle (same pass): never cancel even after 1s.
        assert!(!cancel_if_stale(&entries, "https://x/idle.jpg", 1, false, 10));
        // Wrong generation cannot cancel or remove a newer pending request.
        assert!(cancel_if_stale(&entries, "https://x/fresh.jpg", 99, false, 14));
        assert!(entries.lock().unwrap().contains_key("https://x/fresh.jpg"));
        // Scrolled past (4+ passes and >400ms): cancel and remove.
        assert!(cancel_if_stale(&entries, "https://x/scrolled.jpg", 2, false, 14));
        assert!(!entries.lock().unwrap().contains_key("https://x/scrolled.jpg"));
        // Freshly asked on current pass: keep.
        assert!(!cancel_if_stale(&entries, "https://x/fresh.jpg", 3, false, 14));
        // Old generation cannot overwrite a newer pending request on completion.
        assert!(!commit_if_owner(&entries, "https://x/fresh.jpg", 99, false, 14, Entry::Failed("late error".into(), Instant::now())));
        assert!(matches!(entries.lock().unwrap().get("https://x/fresh.jpg"), Some(Entry::Pending { token: 3, .. })));
        // Matching generation commits cleanly.
        assert!(commit_if_owner(&entries, "https://x/fresh.jpg", 3, false, 14, Entry::Failed("real error".into(), Instant::now())));
        assert!(matches!(entries.lock().unwrap().get("https://x/fresh.jpg"), Some(Entry::Failed(e, _)) if e == "real error"));
    }
}

#[cfg(test)]
mod gate_tests {
    use super::Gate;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn newest_waiter_goes_first() {
        let gate = Gate::new(1);
        let first = gate.acquire().await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for i in 0..3 {
            let (gate, order) = (gate.clone(), order.clone());
            tasks.push(tokio::spawn(async move {
                let _slot = gate.acquire().await;
                order.lock().unwrap().push(i);
            }));
            // Let each one start waiting before the next.
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
        }
        drop(first);
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![2, 1, 0]);
    }
}

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

fn is_public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || a == 0
        || (a == 100 && (b & 0b1100_0000) == 64)
        || (a == 198 && (b & 0b1111_1110) == 18)
        || a >= 240)
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            if let Some(v4) = v6.to_ipv4_mapped().or_else(|| v6.to_ipv4()) {
                return is_public_ipv4(v4);
            }
            let segs = v6.segments();
            !((segs[0] & 0xfe00) == 0xfc00
                || (segs[0] & 0xffc0) == 0xfe80
                || (segs[0] == 0x2001 && segs[1] == 0x0db8))
        }
    }
}

fn validate_parsed_image_url(url: &reqwest::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("unsupported image scheme".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("image URLs cannot carry credentials".into());
    }
    let Some(host) = url.host_str() else {
        return Err("image URL missing host".into());
    };
    let clean = host.trim_end_matches('.');
    let unbracketed = clean.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(clean);
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        if !is_public_ip(ip) {
            return Err("blocked non-public IP address".into());
        }
        return Ok(());
    }
    let lower = unbracketed.to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err("blocked local image hostname".into());
    }
    Ok(())
}

fn is_steam_cdn_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    ["steamstatic.com", "steamusercontent.com", "steampowered.com", "steamcommunity.com", "akamaihd.net"]
        .iter()
        .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

fn is_fake_ip_v4(ip: std::net::IpAddr) -> bool {
    matches!(ip, std::net::IpAddr::V4(v4) if matches!(v4.octets(), [198, 18 | 19, _, _]))
}

fn resolve_public_addrs(host: &str) -> Result<Vec<std::net::SocketAddr>, String> {
    use std::net::ToSocketAddrs;
    let steam_cdn = is_steam_cdn_host(host);
    let mut out = Vec::new();
    for addr in (host, 0).to_socket_addrs().map_err(|e| e.to_string())? {
        if !is_public_ip(addr.ip()) && !(steam_cdn && is_fake_ip_v4(addr.ip())) {
            return Err("blocked non-public DNS resolution".into());
        }
        out.push(addr);
    }
    if out.is_empty() {
        return Err("DNS returned no addresses".into());
    }
    Ok(out)
}

struct PublicDnsResolver;

impl reqwest::dns::Resolve for PublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = tokio::task::spawn_blocking(move || resolve_public_addrs(&host))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .map_err(|e| Box::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, e)) as Box<dyn std::error::Error + Send + Sync>)?;
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

fn image_http_client(proxy: Option<reqwest::Proxy>) -> reqwest::Client {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if let Err(err) = validate_parsed_image_url(attempt.url()) {
            return attempt.error(err);
        }
        attempt.follow()
    });
    let builder = reqwest::Client::builder()
        .user_agent(concat!("SteamInRust/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        // Now and then a picture stalls; give up on it sooner and try
        // again rather than hold a download slot for half a minute.
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(10))
        .redirect(redirect)
        .dns_resolver(Arc::new(PublicDnsResolver));
    let builder = match proxy {
        Some(proxy) => builder.proxy(proxy),
        None => builder,
    };
    builder.build().unwrap_or_default()
}

fn build_http_client() -> reqwest::Client {
    let proxy = client::system_proxy().and_then(|hp| {
        reqwest::Proxy::all(format!("http://{hp}")).ok()
    });
    image_http_client(proxy)
}

fn validate_image_url(uri: &str) -> Result<reqwest::Url, String> {
    if uri.bytes().any(|b| b < 0x20 || b == 0x7f) || uri.contains('\\') {
        return Err("invalid character in image URL".into());
    }
    let url = reqwest::Url::parse(uri).map_err(|e| e.to_string())?;
    validate_parsed_image_url(&url)?;
    Ok(url)
}

async fn read_image_bytes(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|len| len > MAX_IMAGE_BYTES as u64) {
        return Err("image exceeds 16 MiB limit".into());
    }
    let cap = resp.content_length().map(|n| (n as usize).min(MAX_IMAGE_BYTES)).unwrap_or(0);
    let mut buf = Vec::with_capacity(cap);
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
            return Err("image exceeds 16 MiB limit".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[cfg(test)]
mod ssrf_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn rejects_ssrf_private_loopback_and_link_local_urls() {
        for bad in [
            "http://127.0.0.1/a.png",
            "https://127.0.1.1:8080/a.png",
            "http://[::1]/a.png",
            "http://[::ffff:127.0.0.1]/a.png",
            "http://localhost/a.png",
            "https://sub.localhost/a.png",
            "http://169.254.169.254/latest/meta-data/",
            "http://[fe80::1]/a.png",
            "http://10.0.0.1/a.png",
            "http://172.16.0.1/a.png",
            "http://192.168.1.1/a.png",
            "http://[fc00::1]/a.png",
            "http://[fd12:3456::1]/a.png",
            "http://0.0.0.0/a.png",
        ] {
            assert!(validate_image_url(bad).is_err(), "must reject SSRF url {bad}");
        }
        assert!(validate_image_url("https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/440/header.jpg").is_ok());
    }

    #[tokio::test]
    async fn blocks_redirect_ssrf_and_caps_streaming_body_at_16_mib() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17825792\r\nConnection: close\r\n\r\n");
            let block = vec![0u8; 1024 * 1024];
            for _ in 0..17 {
                if sock.write_all(&block).is_err() {
                    break;
                }
            }
        });
        let raw_client = reqwest::Client::new();
        let resp = raw_client.get(format!("http://{addr}/bomb.png")).send().await.unwrap();
        assert!(read_image_bytes(resp).await.is_err(), "image > 16 MiB must be rejected");
        tokio::task::spawn_blocking(move || srv.join().unwrap()).await.unwrap();

        let chunked = TcpListener::bind("127.0.0.1:0").unwrap();
        let caddr = chunked.local_addr().unwrap();
        let csrv = std::thread::spawn(move || {
            let (mut sock, _) = chunked.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
            let chunk_hdr = format!("{:x}\r\n", 1024 * 1024);
            let block = vec![b'a'; 1024 * 1024];
            for _ in 0..17 {
                if sock.write_all(chunk_hdr.as_bytes()).is_err()
                    || sock.write_all(&block).is_err()
                    || sock.write_all(b"\r\n").is_err()
                {
                    break;
                }
            }
            let _ = sock.write_all(b"0\r\n\r\n");
        });
        let resp = raw_client.get(format!("http://{caddr}/chunked.png")).send().await.unwrap();
        assert!(read_image_bytes(resp).await.is_err(), "chunked image > 16 MiB must be rejected");
        drop(raw_client);
        tokio::task::spawn_blocking(move || csrv.join().unwrap()).await.unwrap();

        let redir = TcpListener::bind("127.0.0.1:0").unwrap();
        let raddr = redir.local_addr().unwrap();
        let rsrv = std::thread::spawn(move || {
            let (mut sock, _) = redir.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let cache_http = build_http_client();
        let err = cache_http.get(format!("http://{raddr}/redir")).send().await.unwrap_err();
        assert!(err.is_redirect(), "redirect to link-local IP must be blocked, got {err}");
        tokio::task::spawn_blocking(move || rsrv.join().unwrap()).await.unwrap();

        assert!(validate_image_url("http://2130706433/a.png").is_err());
        assert!(validate_image_url("http://0177.0.0.1/a.png").is_err());
        assert!(resolve_public_addrs("127.0.0.1").is_err());
        assert!(resolve_public_addrs("169.254.169.254").is_err());
        assert!(is_steam_cdn_host("shared.fastly.steamstatic.com"));
        assert!(is_steam_cdn_host("steamstatic.com"));
        assert!(!is_steam_cdn_host("steamstatic.com.evil.example"));
        assert!(is_fake_ip_v4("198.18.0.15".parse().unwrap()));
        assert!(is_fake_ip_v4("198.19.255.1".parse().unwrap()));
        assert!(!is_fake_ip_v4("127.0.0.1".parse().unwrap()));
        assert!(!is_fake_ip_v4("169.254.169.254".parse().unwrap()));
    }

    #[tokio::test]
    async fn images_arrive_through_a_local_proxy() {
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0xFF, 0xD9];
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        let proxy_thread = std::thread::spawn(move || {
            let (mut client, _) = proxy.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match client.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", jpeg.len());
            let _ = client.write_all(head.as_bytes());
            let _ = client.write_all(&jpeg);
            let _ = client.flush();
            let _ = client.shutdown(std::net::Shutdown::Write);
        });

        let http = image_http_client(Some(reqwest::Proxy::all(format!("http://{proxy_addr}")).unwrap()));
        let resp = http.get("http://shared.fastly.steamstatic.com/test.jpg").send().await.unwrap();
        assert!(resp.status().is_success());
        assert!(resp.remote_addr().unwrap().ip().is_loopback(), "the test must actually go through the local proxy");
        let bytes = read_image_bytes(resp).await.unwrap();
        assert!(looks_like_picture(&bytes));
        tokio::task::spawn_blocking(move || proxy_thread.join().unwrap()).await.unwrap();
    }
}
