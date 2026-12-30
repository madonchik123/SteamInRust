//! Installing or updating depots into a game folder.
//!
//! - Files that are already correct are skipped.
//! - On updates, chunks that didn't change are copied from the installed file
//!   instead of downloaded (the old manifest says where they are).
//! - Chunks download in parallel; each is verified (SHA-1) before it's written.
//! - New files are written to `*.sirpart` and renamed when complete, so an
//!   interrupted install never leaves a half-written game file.
//! - Updates can write just the changed chunks into the installed files
//!   instead, without a second copy of each (see [`crate::patch`]).
//! - Every couple of seconds the chunks that reached the disk are noted in a
//!   resume record (see [`crate::resume`]), so a restart, even after the app
//!   was killed, only redoes the last few seconds.

use crate::cdn::Cdn;
use crate::manifest::{Chunk, FileEntry, Manifest};
use crate::patch::{self, Patching};
use crate::resume::{self, FileState, Fingerprint, Record};
use crate::{Error, Result, chunk};
use futures_util::StreamExt;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
#[cfg(not(any(windows, unix)))]
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

pub struct DepotJob {
    pub depot: u32,
    pub manifest: Manifest,
    pub key: Vec<u8>,
    /// The currently installed version, if any (enables chunk reuse).
    pub old: Option<Manifest>,
}

/// Live progress, shared with the UI.
#[derive(Debug, Default)]
pub struct Progress {
    /// Bytes that must come over the network.
    pub download_total: AtomicU64,
    pub downloaded: AtomicU64,
    /// Bytes that end up on disk (including reused/skipped).
    pub disk_total: AtomicU64,
    pub disk_done: AtomicU64,
    pub files_total: AtomicUsize,
    pub files_done: AtomicUsize,
    pub paused: AtomicBool,
    pub cancel: AtomicBool,
    /// Stop without cleaning up (another download goes first; this one
    /// continues from what's on disk later).
    pub stop: AtomicBool,
    /// The download ended (done, failed or cancelled): progress updates stop.
    pub ended: AtomicBool,
    /// Bytes actually written to disk (not files found already complete),
    /// for an honest disk speed.
    pub written: AtomicU64,
    /// KB/s, 0 = unlimited. Use set_limit_kbps to change a running transfer.
    pub limit_kbps: AtomicU64,
    next_chunk: std::sync::Mutex<Option<Instant>>,
    limit_changed: tokio::sync::Notify,
    /// Parallel chunk downloads.
    pub concurrency: AtomicU32,
    pub phase: std::sync::Mutex<Phase>,
    /// Things worth telling the user that don't stop the download,
    /// e.g. a part of the game this account doesn't include.
    pub notes: std::sync::Mutex<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Preparing,
    Checking,
    Downloading,
    Finishing,
    Done,
}

impl Progress {
    /// A speed change starts a fresh budget. Already received bytes must not
    /// turn into a long wait when the player lowers the limit mid-download.
    pub fn set_limit_kbps(&self, limit: u64) {
        let mut next = self.next_chunk.lock().unwrap();
        if self.limit_kbps.swap(limit, Ordering::Relaxed) != limit {
            *next = None;
            self.limit_changed.notify_waiters();
        }
    }

    fn chunk_deadline(&self, bytes: u64, now: Instant) -> Option<Instant> {
        let mut next = self.next_chunk.lock().unwrap();
        let limit = self.limit_kbps.load(Ordering::Relaxed);
        if limit == 0 {
            return None;
        }
        let cost = Duration::from_secs_f64(bytes as f64 / (limit as f64 * 1024.0));
        *next = Some(next.unwrap_or(now).max(now) + cost);
        *next
    }

    pub fn set_phase(&self, p: Phase) {
        *self.phase.lock().unwrap() = p;
    }
    pub fn phase(&self) -> Phase {
        *self.phase.lock().unwrap()
    }
    pub fn fraction(&self) -> f32 {
        let t = self.disk_total.load(Ordering::Relaxed).max(1);
        self.disk_done.load(Ordering::Relaxed) as f32 / t as f32
    }
}

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub files: usize,
    pub skipped: usize,
    /// Files patched where they are.
    pub patched: usize,
    pub reused_bytes: u64,
    pub downloaded_bytes: u64,
    pub removed: usize,
    /// Already on disk from an earlier, interrupted attempt.
    pub resumed_bytes: u64,
}

/// How often finished chunks are noted in the resume record.
const SAVE_EVERY: Duration = Duration::from_secs(10);

/// One unit of work: produce `chunk` for `file` (download or copy).
struct Work {
    file: usize,
    /// Position in the file's chunk list (for the resume record).
    index: usize,
    depot: u32,
    key: Arc<Vec<u8>>,
    chunk: Chunk,
    /// Where an identical chunk sits in the installed version: which of its
    /// files, and the offset.
    reuse_from: Option<(usize, u64)>,
}

/// A file this download writes.
struct Planned {
    path: PathBuf,
    entry: FileEntry,
    print: Fingerprint,
    /// Chunks still to write.
    left: usize,
    /// Patched where it is, instead of built as a `.sirpart`.
    in_place: bool,
    /// How big the file to patch is now, and the parts of it that change.
    old_len: u64,
    changes: Vec<(u64, u64)>,
}

impl Planned {
    /// The file its chunks are written to.
    fn target(&self) -> PathBuf {
        if self.in_place { self.path.clone() } else { part_path(&self.path) }
    }

    /// Every chunk is written: make it the finished file.
    fn finish(&self) -> Result<()> {
        if !self.in_place {
            return finish_file(&self.path);
        }
        ensure_not_symlink(&self.path)?;
        let file = OpenOptions::new().write(true).open(&self.path)?;
        if file.metadata()?.len() != self.entry.size {
            file.set_len(self.entry.size)?;
        }
        Ok(())
    }
}

fn sha1_file(path: &Path) -> Option<Vec<u8>> {
    let mut f = fs::File::open(path).ok()?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().to_vec())
}

fn part_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".sirpart");
    PathBuf::from(s)
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn is_windows_reserved(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("");
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return true;
    }
    if stem.len() > 3
        && stem.is_char_boundary(3)
        && (stem[..3].eq_ignore_ascii_case("COM") || stem[..3].eq_ignore_ascii_case("LPT"))
        && matches!(&stem[3..], "\u{00b9}" | "\u{00b2}" | "\u{00b3}")
    {
        return true;
    }
    false
}

fn is_valid_segment(seg: &str) -> bool {
    if seg.is_empty() || seg == "." || seg == ".." {
        return false;
    }
    if seg.contains(['/', '\\', '\0']) || seg.chars().any(|c| (c as u32) < 0x20) {
        return false;
    }
    // Names only Windows can't hold (a trailing dot or space, a drive colon,
    // CON/NUL/COM1...): fine for Mac and Linux depots, which do ship them.
    if cfg!(windows) && (seg.ends_with('.') || seg.ends_with(' ') || seg.contains(':') || is_windows_reserved(seg)) {
        return false;
    }
    let lower = seg.to_ascii_lowercase();
    if lower.ends_with(".sirpart") || matches!(lower.as_str(), resume::FILE_NAME | ".sirresume.tmp" | patch::JOURNAL) {
        return false;
    }
    let mut comps = Path::new(seg).components();
    matches!((comps.next(), comps.next()), (Some(Component::Normal(s)), None) if !s.is_empty())
}

/// Validate a single folder name (e.g. `<library>/steamapps/common/<folder>`).
pub fn validate_folder_name(name: &str) -> Result<String> {
    if !is_valid_segment(name) {
        return Err(Error::Format(format!("unsafe folder name: {name:?}")));
    }
    Ok(name.to_string())
}

/// Validate a relative manifest path (`\` normalized to `/`), allowing only
/// non-empty `Component::Normal` segments without reserved names or `.sirpart`.
pub fn validate_rel_path(rel: &str) -> Result<PathBuf> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(Error::Format(format!("unsafe manifest path: {rel:?}")));
    }
    let norm = rel.replace('\\', "/");
    let mut out = PathBuf::new();
    for seg in norm.split('/') {
        if !is_valid_segment(seg) {
            return Err(Error::Format(format!("unsafe manifest path: {rel:?}")));
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty()
        || !out.components().all(|c| matches!(c, Component::Normal(s) if !s.is_empty()))
    {
        return Err(Error::Format(format!("unsafe manifest path: {rel:?}")));
    }
    Ok(out)
}

/// Verify `dir` (if it already exists) is a real directory, not a symlink/reparse point.
pub fn ensure_real_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if is_symlink_or_reparse(&m) => {
            Err(Error::Format(format!("refusing symlink directory: {}", dir.display())))
        }
        Ok(m) if !m.is_dir() => Err(Error::Format(format!("not a directory: {}", dir.display()))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Io(e)),
    }
}

fn ensure_not_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if is_symlink_or_reparse(&m) => {
            Err(Error::Format(format!("refusing symlink target: {}", path.display())))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Io(e)),
    }
}

fn resolve_inside_opts(dir: &Path, rel: &str, allow_leaf_symlink: bool) -> Result<PathBuf> {
    let rel_path = validate_rel_path(rel)?;
    ensure_real_dir(dir)?;
    let mut cur = dir.to_path_buf();
    let mut comps = rel_path.components().peekable();
    while let Some(c) = comps.next() {
        cur.push(c);
        let is_last = comps.peek().is_none();
        match fs::symlink_metadata(&cur) {
            Ok(m) => {
                if is_symlink_or_reparse(&m) && !(allow_leaf_symlink && is_last) {
                    return Err(Error::Format(format!("refusing symlink path component in {rel:?}")));
                }
                if !is_last && !m.is_dir() {
                    return Err(Error::Format(format!("non-directory ancestor in {rel:?}")));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                for rest in comps {
                    cur.push(rest);
                }
                break;
            }
            Err(e) => return Err(Error::Io(e)),
        }
    }
    Ok(cur)
}

/// Validate `rel` and check via `symlink_metadata` that `dir` and every
/// existing component inside `dir` along `rel` is free of symlinks/reparse points.
pub fn resolve_inside(dir: &Path, rel: &str) -> Result<PathBuf> {
    resolve_inside_opts(dir, rel, false)
}

#[cfg(unix)]
fn validate_symlink_target(dir: &Path, link_path: &Path, target: &str) -> Result<()> {
    if target.is_empty() || target.contains('\0') {
        return Err(Error::Format(format!("unsafe symlink target: {target:?}")));
    }
    let norm = target.replace('\\', "/");
    if norm.starts_with('/') {
        return Err(Error::Format(format!("refusing absolute symlink target: {target:?}")));
    }
    let rel_link = link_path.strip_prefix(dir).map_err(|_| Error::Format("symlink outside dir".into()))?;
    let mut stack: Vec<String> = rel_link
        .parent()
        .map(|p| p.components().filter_map(|c| match c { Component::Normal(s) => Some(s.to_string_lossy().into_owned()), _ => None }).collect())
        .unwrap_or_default();
    for seg in norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return Err(Error::Format(format!("symlink target escapes install dir: {target:?}")));
                }
            }
            s => stack.push(s.to_string()),
        }
    }
    Ok(())
}

/// Bring `dir` to the versions in `jobs`, building every file that changed
/// anew.
pub async fn install(cdn: Arc<Cdn>, dir: &Path, jobs: Vec<DepotJob>, progress: Arc<Progress>) -> Result<Report> {
    update(cdn, dir, jobs, Patching::default(), progress).await
}

/// Bring `dir` to the versions in `jobs`; `how` says whether installed files
/// may be patched where they are.
pub async fn update(cdn: Arc<Cdn>, dir: &Path, jobs: Vec<DepotJob>, how: Patching, progress: Arc<Progress>) -> Result<Report> {
    let mut report = Report::default();
    progress.set_phase(Phase::Checking);
    ensure_real_dir(dir)?;
    for job in &jobs {
        for f in &job.manifest.files {
            validate_rel_path(&f.name)?;
        }
    }
    fs::create_dir_all(dir)?;
    ensure_real_dir(dir)?;
    ensure_not_symlink(&Record::path(dir))?;
    ensure_not_symlink(&dir.join(".sirresume.tmp"))?;
    ensure_not_symlink(&patch::journal_path(dir))?;

    // A file can be in more than one depot (a language or platform depot
    // replacing a base file). Like Steam, the later depot's copy wins; the
    // earlier one is skipped, so the file is never written (and its
    // temporary file renamed) twice.
    let key_of = |name: &str| name.replace('\\', "/").to_lowercase();
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (i, job) in jobs.iter().enumerate() {
        for f in job.manifest.files.iter().filter(|f| !f.directory) {
            owner.insert(key_of(&f.name), i);
        }
    }

    // What an earlier, interrupted attempt already finished. Only entries
    // that still match what's on disk are carried over.
    let mut saved = Record::load(dir);
    if !how.unfinished {
        saved.files.retain(|_, s| !matches!(s, FileState::Patching(_)));
    }
    let mut journaled = how.unfinished && patch::has_journal(dir)?;
    // Whether files it changed for yet another version may be around.
    let mut mixed = !saved.files.is_empty() && {
        let wanted: HashSet<Fingerprint> = jobs.iter().flat_map(|j| &j.manifest.files).map(resume::fingerprint).collect();
        saved.files.iter().any(|(fp, s)| !matches!(s, FileState::Partial(_)) && !wanted.contains(fp))
    };
    if journaled && (mixed || !saved.is_patching()) {
        // Begun for another version, or was already being taken back.
        mixed = patch::undo(dir).inspect_err(|e| tracing::warn!("couldn't take back an unfinished update, checking its files instead: {e}")).is_err();
        saved = Record::default();
        journaled = false;
    }
    if !journaled {
        patch::remove_journal(dir)?;
    }
    let mut record = Record::default();
    let installed_at = how.installed_at.filter(|_| !how.check);

    // Plan: which files need work, and where each chunk comes from.
    let mut files: Vec<Planned> = Vec::new();
    let mut work: Vec<Work> = Vec::new();
    // The installed version's files, to take chunks from.
    let mut sources: Vec<(PathBuf, String)> = Vec::new();
    // Bytes that stay where they are in files being patched.
    let mut kept = 0;
    let mut begun = false;
    for (job_index, job) in jobs.iter().enumerate() {
        let key = Arc::new(job.key.clone());
        let mut old_files: HashMap<String, &FileEntry> = HashMap::new();
        // Index of every verified chunk in the installed version, for reuse.
        let mut old_chunks: HashMap<&[u8], (usize, u64)> = HashMap::new();
        for f in job.old.iter().flat_map(|m| &m.files).filter(|f| !f.directory && f.link.is_none()) {
            let Ok(old_path) = resolve_inside(dir, &f.name) else { continue };
            let is_reg = fs::symlink_metadata(&old_path)
                .map(|m| !is_symlink_or_reparse(&m) && m.is_file())
                .unwrap_or(false);
            if !is_reg {
                continue;
            }
            old_files.insert(key_of(&f.name), f);
            for c in &f.chunks {
                if c.sha.len() == 20 {
                    old_chunks.entry(c.sha.as_slice()).or_insert((sources.len(), c.offset));
                }
            }
            sources.push((old_path, key_of(&f.name)));
        }
        for f in &job.manifest.files {
            let path = resolve_inside(dir, &f.name)?;
            if f.directory {
                fs::create_dir_all(&path)?;
                ensure_real_dir(&path)?;
                continue;
            }
            if f.link.is_some() || owner.get(&key_of(&f.name)) != Some(&job_index) {
                continue;
            }
            progress.disk_total.fetch_add(f.size, Ordering::Relaxed);
            report.files += 1;
            let fp = resume::fingerprint(f);
            let on_disk = fs::symlink_metadata(&path).ok().filter(|m| !is_symlink_or_reparse(m) && m.is_file());
            let size_ok = on_disk.as_ref().is_some_and(|m| m.len() == f.size);
            let old = old_files.get(&key_of(&f.name)).copied();
            let trusted = on_disk.as_ref().and_then(|m| patch::trusted(old, m, installed_at));
            // An earlier attempt already began to patch it.
            let patching = match saved.files.get(&fp) {
                Some(FileState::Patching(b)) if on_disk.is_some() && b.len() == f.chunks.len() => Some(b.clone()),
                _ => None,
            };
            // Unchanged since the installed version, or finished by an
            // earlier attempt, and the size matches: trust it.
            let same_as_old = old.is_some_and(|o| f.sha.len() == 20 && o.sha == f.sha) && (!mixed && !how.check || trusted.is_some());
            let finished_before = f.sha.len() == 20 && saved.files.get(&fp) == Some(&FileState::Finished);
            let mut complete = size_ok && patching.is_none() && (same_as_old || finished_before);
            // Chunks an earlier attempt wrote to the unfinished file.
            let part_len = fs::symlink_metadata(part_path(&path)).ok().filter(|m| !is_symlink_or_reparse(m) && m.is_file()).map(|m| m.len());
            let mut done = match saved.files.get(&fp) {
                Some(FileState::Partial(b)) if part_len == Some(f.size) && b.len() == f.chunks.len() => Some(b.clone()),
                _ => None,
            };
            let can_patch = || how.in_place && !journaled && patch::is_covered(f) && !patch::needs_new_file(&path) && OpenOptions::new().write(true).open(&path).is_ok();
            let mut in_place = false;
            if !complete && on_disk.is_some() && (patching.is_some() || done.is_none() && can_patch()) {
                let stopped = || progress.cancel.load(Ordering::Relaxed) || progress.stop.load(Ordering::Relaxed);
                let Some(here) = patch::in_place(&path, f, patching.as_ref(), trusted, stopped)? else { return Err(stop_reason(&progress)) };
                let stays: u64 = f.chunks.iter().enumerate().filter(|(i, _)| here.get(*i)).map(|(_, c)| c.size as u64).sum();
                complete = size_ok && patching.is_none() && stays == f.size;
                in_place = !complete && (patching.is_some() || !patch::better_anew(f.size, stays, how.journal));
                if in_place {
                    done = Some(here);
                }
            } else if !complete && size_ok {
                complete = sha1_file(&path).is_some_and(|h| f.sha.len() == 20 && h == f.sha);
            }
            if complete {
                report.skipped += 1;
                progress.disk_done.fetch_add(f.size, Ordering::Relaxed);
                record.mark_finished(fp);
                continue;
            }
            if let Some(b) = &done {
                record.files.insert(fp, if in_place { FileState::Patching(b.clone()) } else { FileState::Partial(b.clone()) });
            }
            let idx = files.len();
            let mut left = 0;
            for (index, c) in f.chunks.iter().enumerate() {
                if done.as_ref().is_some_and(|b| b.get(index)) {
                    progress.disk_done.fetch_add(c.size as u64, Ordering::Relaxed);
                    if in_place && patching.is_none() {
                        kept += c.size as u64;
                    } else {
                        report.resumed_bytes += c.size as u64;
                    }
                    continue;
                }
                left += 1;
                let reuse_from = if c.sha.len() == 20 {
                    old_chunks.get(c.sha.as_slice()).copied()
                } else {
                    None
                };
                if reuse_from.is_none() {
                    progress.download_total.fetch_add(c.compressed as u64, Ordering::Relaxed);
                }
                work.push(Work { file: idx, index, depot: job.depot, key: key.clone(), chunk: c.clone(), reuse_from });
            }
            // What it takes up besides the installed version.
            let old_len = if in_place { on_disk.map_or(0, |m| m.len()) } else { part_len.unwrap_or(0) };
            let changes = done.as_ref().filter(|_| in_place).map(|here| patch::rewritten(f, here, old_len)).unwrap_or_default();
            begun |= patching.is_some();
            report.patched += usize::from(in_place);
            files.push(Planned { path, entry: f.clone(), print: fp, left, in_place, old_len, changes });
        }
    }
    progress.files_total.store(files.len(), Ordering::Relaxed);

    // A journal is complete before the first change, or there is none.
    let journal = how.journal && !journaled && !begun && report.patched > 0;
    let changed: u64 = files.iter().flat_map(|f| &f.changes).map(|(start, end)| end - start).sum();
    let need = files.iter().map(|f| f.entry.size.saturating_sub(f.old_len)).sum::<u64>() + if journal { changed } else { 0 };
    if let Ok(free) = fs4::available_space(dir)
        && need > free
    {
        return Err(Error::NoSpace(need - free));
    }
    if report.patched > 0 {
        let size: u64 = files.iter().filter(|f| f.in_place).map(|f| f.entry.size).sum();
        tracing::info!("patching {} files in place: {} of {} MB change, {} MB of room needed (journal: {})", report.patched, changed / 1_048_576, size / 1_048_576, need / 1_048_576, journal || journaled);
    }
    if journal {
        let originals = files.iter().filter(|f| f.in_place).map(|f| patch::Original { name: f.entry.name.clone(), path: f.path.clone(), parts: f.changes.clone() }).collect::<Vec<_>>();
        let (at, stopped) = (dir.to_path_buf(), progress.clone());
        let written = tokio::task::spawn_blocking(move || patch::write_journal(&at, &originals, || stopped.cancel.load(Ordering::Relaxed) || stopped.stop.load(Ordering::Relaxed)));
        match written.await.map_err(|_| Error::Cancelled)? {
            Ok(true) => {}
            Ok(false) => return Err(stop_reason(&progress)),
            Err(e) => {
                let _ = patch::remove_journal(dir);
                return Err(e);
            }
        }
    }
    // The files being patched are on record before anything happens to them.
    let reserved = if report.patched > 0 { record.save(dir).map_err(Error::Io) } else { Ok(()) }.and_then(|()| reserve(dir, &files));
    if let Err(e) = reserved {
        if !begun && !journaled {
            // Nothing was written yet: leave the installed files as they were.
            for f in files.iter().filter(|f| f.in_place && f.old_len < f.entry.size) {
                let _ = OpenOptions::new().write(true).open(&f.path).and_then(|file| file.set_len(f.old_len));
            }
            let _ = patch::remove_journal(dir);
            Record::remove(dir);
        }
        return Err(e);
    }

    // An update swaps its finished files in at the end, all together: until
    // then it can be taken back.
    let hold = report.patched > 0 || (how.in_place && jobs.iter().any(|j| j.old.is_some()));
    let remaining: Vec<AtomicUsize> = files.iter().map(|f| AtomicUsize::new(f.left)).collect();
    // Empty files, and files an earlier attempt wrote completely, are done.
    for (i, f) in files.iter().enumerate() {
        if f.left == 0 {
            if !hold {
                f.finish()?;
                record.mark_finished(f.print);
            }
            progress.files_done.fetch_add(1, Ordering::Relaxed);
            remaining[i].store(usize::MAX, Ordering::Relaxed);
        }
    }
    if report.resumed_bytes > 0 {
        tracing::info!("resuming: {} MB already on disk from the last attempt", report.resumed_bytes / 1_048_576);
    }
    let checkpoint = Arc::new(Checkpoint::new(dir, record, &files));
    // Saved now so entries that no longer apply are dropped right away.
    checkpoint.save(true);
    let saver = {
        let checkpoint = checkpoint.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(SAVE_EVERY).await;
                let checkpoint = checkpoint.clone();
                let _ = tokio::task::spawn_blocking(move || checkpoint.save(false)).await;
            }
        })
    };

    progress.set_phase(Phase::Downloading);
    let reused = Arc::new(AtomicU64::new(0));
    let concurrency = progress.concurrency.load(Ordering::Relaxed).clamp(1, 64) as usize;
    let cpu = Arc::new(Semaphore::new(unpack_threads(std::thread::available_parallelism().map_or(1, |n| n.get()))));
    // Twice as many chunks under way as connections: the connections stay
    // busy while other chunks are unpacked and written.
    let under_way = concurrency * 2;
    let (net, disk) = (Arc::new(Semaphore::new(concurrency)), Arc::new(Semaphore::new(under_way)));
    // Closed once the download fails or stops.
    let ended = Arc::new(Semaphore::new(0));

    // Chunks to take from a part of a file that is about to change.
    let patched: HashMap<String, usize> = files.iter().enumerate().filter(|(_, f)| f.in_place).map(|(i, f)| (key_of(&f.entry.name), i)).collect();
    let changing = |w: &Work| {
        let (source, at) = w.reuse_from?;
        let file = *patched.get(&sources[source].1)?;
        patch::touches(&files[file].changes, at, at + w.chunk.size as u64).then_some(patch::Move {
            from: (file, at),
            to: files[w.file].in_place.then_some((w.file, w.chunk.offset)),
            size: w.chunk.size as u64,
        })
    };
    let mut moves = Vec::new();
    let (moved, mut work): (Vec<Work>, Vec<Work>) = work.into_iter().partition(|w| {
        let m = changing(w);
        moves.extend(m);
        m.is_some()
    });
    let sources: Arc<Vec<PathBuf>> = Arc::new(sources.into_iter().map(|(path, _)| path).collect());
    let handle_count = files.len();
    let writer = Arc::new(Writer {
        files,
        remaining,
        handles: std::sync::Mutex::new((0..handle_count).map(|_| None).collect()),
        progress: progress.clone(),
        checkpoint: checkpoint.clone(),
        hold,
    });
    let mut result: Result<()> = Ok(());
    match copy_moved(moved, &moves, &sources, &writer, &disk, &reused).await {
        Ok(lost) => work.extend(lost),
        Err(e) => {
            result = Err(e);
            work.clear();
        }
    }
    // File by file, front to back: easier on the drive.
    work.sort_by_key(|w| (w.file, w.chunk.offset));

    let mut chunks = futures_util::stream::iter(work.into_iter().map(|w| {
        let (cdn, sources, writer, progress, reused) = (cdn.clone(), sources.clone(), writer.clone(), progress.clone(), reused.clone());
        let (cpu, net, disk, ended) = (cpu.clone(), net.clone(), disk.clone(), ended.clone());
        async move {
            if ended.is_closed() {
                return Err(Error::Cancelled);
            }
            until_ended(&ended, wait_while_paused(&progress)).await.unwrap_or(Err(Error::Cancelled))?;
            let reusable = match w.reuse_from {
                Some((src, off)) => {
                    let (size, sha) = (w.chunk.size as usize, w.chunk.sha.clone());
                    on_cpu(&cpu, move || read_range(&sources[src], off, size).filter(|d| chunk::verify(d, &sha))).await?
                }
                None => None,
            };
            let data = match reusable {
                Some(d) => {
                    reused.fetch_add(d.len() as u64, Ordering::Relaxed);
                    d
                }
                None => {
                    if w.reuse_from.is_some() {
                        progress.download_total.fetch_add(w.chunk.compressed as u64, Ordering::Relaxed);
                    }
                    loop {
                        match download(&cdn, &w, &progress, &net, &cpu, &ended).await {
                            Ok(d) => break d,
                            // Paused meanwhile (the connection dropped, say):
                            // try again once the download resumes.
                            Err(_) if progress.paused.load(Ordering::Relaxed) => until_ended(&ended, wait_while_paused(&progress)).await.unwrap_or(Err(Error::Cancelled))?,
                            Err(e) => return Err(e),
                        }
                    }
                }
            };
            blocking(&disk, move || writer.put(&w, &data)).await??;
            Ok(())
        }
    }))
    .buffer_unordered(under_way);
    // The first failure ends the download: the chunks still waiting are
    // never started, but those already here are unpacked, written and noted.
    while let Some(done) = chunks.next().await {
        if result.is_ok() && done.is_err() {
            result = done;
            ended.close();
        }
    }
    saver.abort();
    if let Err(e) = result {
        // Writes already handed to the disk finish first: nothing may touch
        // these files once this returns.
        let _ = disk.acquire_many(under_way as u32).await;
        writer.drop_all_handles();
        // Keep what made it to disk for the next attempt (a cancelled
        // download is cleaned up by the caller instead).
        if !matches!(e, Error::Cancelled) || writer.hold {
            let checkpoint = checkpoint.clone();
            let _ = tokio::task::spawn_blocking(move || checkpoint.save(false)).await;
        }
        checkpoint.close();
        return Err(e);
    }

    progress.set_phase(Phase::Finishing);
    if hold {
        let (at, writer) = (dir.to_path_buf(), writer.clone());
        tokio::task::spawn_blocking(move || writer.finish_all(&at)).await.map_err(|_| Error::Cancelled)??;
    }
    // Remove files the new version no longer has.
    #[cfg(unix)]
    unix_finish(dir, &jobs)?;
    for job in &jobs {
        if let Some(old) = &job.old {
            let keep: HashSet<String> = job.manifest.files.iter().map(|f| key_of(&f.name)).collect();
            for f in old.files.iter().filter(|f| !f.directory && !keep.contains(&key_of(&f.name))) {
                if let Ok(path) = resolve_inside(dir, &f.name)
                    && fs::remove_file(path).is_ok()
                {
                    report.removed += 1;
                }
            }
        }
    }
    // Complete: nothing left to resume.
    checkpoint.close();
    Record::remove(dir);
    report.reused_bytes = kept + reused.load(Ordering::Relaxed);
    report.downloaded_bytes = progress.downloaded.load(Ordering::Relaxed);
    progress.set_phase(Phase::Done);
    Ok(report)
}

/// Why a download that was told to end does so.
fn stop_reason(progress: &Progress) -> Error {
    if progress.cancel.load(Ordering::Relaxed) { Error::Cancelled } else { Error::Stopped }
}

/// Take the room the files need: unfinished ones at full size, and patched
/// ones as big as they'll get (a smaller one is cut at the very end).
fn reserve(dir: &Path, files: &[Planned]) -> Result<()> {
    for f in files {
        if let Some(parent) = f.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let checked = resolve_inside(dir, &f.entry.name)?;
        if f.in_place {
            if f.old_len < f.entry.size {
                OpenOptions::new().write(true).open(&checked)?.set_len(f.entry.size)?;
            }
            continue;
        }
        let part = part_path(&checked);
        ensure_not_symlink(&part)?;
        let file = OpenOptions::new().create(true).write(true).truncate(false).open(&part)?;
        file.set_len(f.entry.size)?;
    }
    Ok(())
}

/// Copy the chunks that only moved within the files being patched, before
/// anything else is written there. Returns those that couldn't be had, to
/// be downloaded.
async fn copy_moved(work: Vec<Work>, moves: &[patch::Move], sources: &Arc<Vec<PathBuf>>, writer: &Arc<Writer>, disk: &Arc<Semaphore>, reused: &AtomicU64) -> Result<Vec<Work>> {
    let work: Vec<Arc<Work>> = work.into_iter().map(Arc::new).collect();
    let read = |w: &Arc<Work>| {
        let (w, sources) = (w.clone(), sources.clone());
        move || {
            let (source, at) = w.reuse_from?;
            read_range(&sources[source], at, w.chunk.size as usize).filter(|d| chunk::verify(d, &w.chunk.sha))
        }
    };
    let mut held: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut lost = Vec::new();
    for step in patch::order(moves) {
        wait_while_paused(&writer.progress).await?;
        match step {
            patch::Step::Hold(i) => {
                if let Some(data) = blocking(disk, read(&work[i])).await? {
                    held.insert(i, data);
                }
            }
            patch::Step::Copy(i) => {
                let (read, held, w, writer) = (read(&work[i]), held.remove(&i), work[i].clone(), writer.clone());
                let copied = blocking(disk, move || match held.or_else(read) {
                    Some(data) => writer.put(&w, &data).map(|()| true),
                    None => Ok(false),
                });
                if copied.await?? {
                    reused.fetch_add(work[i].chunk.size as u64, Ordering::Relaxed);
                } else {
                    lost.push(i);
                }
            }
            patch::Step::Fetch(i) => lost.push(i),
        }
    }
    let again = |i: usize| {
        let w = &work[i];
        writer.progress.download_total.fetch_add(w.chunk.compressed as u64, Ordering::Relaxed);
        Work { file: w.file, index: w.index, depot: w.depot, key: w.key.clone(), chunk: w.chunk.clone(), reuse_from: None }
    };
    Ok(lost.into_iter().map(again).collect())
}

/// Writes chunks where they belong, and makes files final once they're whole.
struct Writer {
    files: Vec<Planned>,
    /// Chunks still to write, per file.
    remaining: Vec<AtomicUsize>,
    /// Open write handles cached per active file (avoids per-chunk open/close
    /// and symlink checks on Windows/macOS/Linux, #355).
    handles: std::sync::Mutex<Vec<Option<Arc<fs::File>>>>,
    progress: Arc<Progress>,
    checkpoint: Arc<Checkpoint>,
    /// Make them final all together at the end, not one by one.
    hold: bool,
}

impl Writer {
    fn open_handle(&self, file_idx: usize) -> Result<Arc<fs::File>> {
        {
            let guard = self.handles.lock().unwrap();
            if let Some(h) = &guard[file_idx] {
                return Ok(h.clone());
            }
        }
        let target = self.files[file_idx].target();
        ensure_not_symlink(&target)?;
        let f = Arc::new(OpenOptions::new().write(true).open(&target)?);
        let mut guard = self.handles.lock().unwrap();
        if let Some(existing) = &guard[file_idx] {
            return Ok(existing.clone());
        }
        guard[file_idx] = Some(f.clone());
        Ok(f)
    }

    fn drop_handle(&self, file_idx: usize) {
        self.handles.lock().unwrap()[file_idx] = None;
    }

    fn drop_all_handles(&self) {
        for slot in self.handles.lock().unwrap().iter_mut() {
            *slot = None;
        }
    }

    /// The write and its notes go together: a chunk that reached the disk is
    /// noted even if another one fails meanwhile.
    fn put(&self, w: &Work, data: &[u8]) -> Result<()> {
        let f = &self.files[w.file];
        let handle = self.open_handle(w.file)?;
        write_at_handle(&handle, w.chunk.offset, data)?;
        drop(handle);
        self.checkpoint.wrote(w.file, w.index);
        self.progress.disk_done.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.progress.written.fetch_add(data.len() as u64, Ordering::Relaxed);
        if self.remaining[w.file].fetch_sub(1, Ordering::AcqRel) == 1 {
            self.drop_handle(w.file);
            if !self.hold {
                f.finish()?;
                self.checkpoint.finished(w.file);
            }
            self.progress.files_done.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Every chunk of every file is written: complete the update. Without the
    /// journal it can only go forward, so that goes once all is on the disk.
    fn finish_all(&self, dir: &Path) -> Result<()> {
        self.drop_all_handles();
        for f in self.files.iter().filter(|f| f.in_place) {
            OpenOptions::new().write(true).open(&f.path)?.sync_all()?;
        }
        self.checkpoint.save(true);
        patch::remove_journal(dir)?;
        self.files.iter().try_for_each(Planned::finish)
    }
}

/// Keeps the resume record up to date while chunks are written.
struct Checkpoint {
    dir: PathBuf,
    /// Per file: the file being written, the finished one, fingerprint, chunk count.
    files: Vec<(PathBuf, PathBuf, Fingerprint, usize)>,
    /// Written, but not yet flushed to disk and noted.
    pending: std::sync::Mutex<Pending>,
    /// The record as saved. Its lock is held for a whole save, so saves
    /// never overlap; `None` once the download ended (no more saves).
    record: std::sync::Mutex<Option<Record>>,
}

#[derive(Default)]
struct Pending {
    chunks: Vec<(usize, usize)>,
    finished: Vec<usize>,
}

impl Checkpoint {
    fn new(dir: &Path, record: Record, files: &[Planned]) -> Checkpoint {
        let files = files.iter().map(|f| (f.target(), f.path.clone(), f.print, f.entry.chunks.len())).collect();
        Checkpoint { dir: dir.to_path_buf(), files, pending: Default::default(), record: std::sync::Mutex::new(Some(record)) }
    }

    /// Chunk `index` of file `file` was written (not necessarily flushed yet).
    fn wrote(&self, file: usize, index: usize) {
        self.pending.lock().unwrap().chunks.push((file, index));
    }

    /// File `file` is complete and has its final name.
    fn finished(&self, file: usize) {
        self.pending.lock().unwrap().finished.push(file);
    }

    /// Flush the files written since the last save, then note their chunks.
    /// Anything that can't be flushed is left out (downloaded again later).
    fn save(&self, always: bool) {
        let mut guard = self.record.lock().unwrap();
        let Some(record) = guard.as_mut() else { return };
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());
        if pending.chunks.is_empty() && pending.finished.is_empty() && !always {
            return;
        }
        let touched: std::collections::BTreeSet<usize> = pending.chunks.iter().map(|c| c.0).chain(pending.finished.iter().copied()).collect();
        let flushed: std::collections::HashSet<usize> = touched
            .into_iter()
            .filter(|&i| {
                let (part, done, ..) = &self.files[i];
                // A file can get its final name between being written and now.
                [part, done].iter().any(|p| {
                    !fs::symlink_metadata(p).is_ok_and(|m| is_symlink_or_reparse(&m))
                        && OpenOptions::new().write(true).open(p).and_then(|f| f.sync_data()).is_ok()
                })
            })
            .collect();
        for (file, index) in pending.chunks.into_iter().filter(|c| flushed.contains(&c.0)) {
            let (_, _, fp, n) = self.files[file];
            record.mark_chunk(fp, n, index);
        }
        for file in pending.finished.into_iter().filter(|f| flushed.contains(f)) {
            record.mark_finished(self.files[file].2);
        }
        if let Err(e) = record.save(&self.dir) {
            tracing::warn!("couldn't save download progress: {e}");
        }
    }

    /// No more saves (waits for one in progress).
    fn close(&self) {
        *self.record.lock().unwrap() = None;
    }
}

/// How many chunks are unpacked at once: most of the processor, with a
/// quarter of it, and at least one core, left for the rest of the PC. More
/// than 12 brought nothing even at 130 MB/s.
fn unpack_threads(cores: usize) -> usize {
    cores.saturating_sub((cores / 4).max(1)).clamp(1, 12)
}

/// While it lives, this thread only gets the processor time other programs
/// (and our own window) leave, so a small PC stays usable during a download.
struct LowPriority;

impl LowPriority {
    fn begin() -> LowPriority {
        #[cfg(windows)]
        set_thread_priority(windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL);
        LowPriority
    }
}

impl Drop for LowPriority {
    /// The runtime uses its threads again for other work.
    fn drop(&mut self) {
        #[cfg(windows)]
        set_thread_priority(windows_sys::Win32::System::Threading::THREAD_PRIORITY_NORMAL);
    }
}

#[cfg(windows)]
fn set_thread_priority(priority: i32) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
    // SAFETY: the handle is this thread's own pseudo handle.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) };
}

/// Run `work` (decrypting, unpacking, checking a chunk) on a thread of its
/// own, at low priority. All chunks are driven by one task, so doing it there
/// would unpack them one after another, however many are downloaded at once.
async fn on_cpu<T: Send + 'static>(cpu: &Arc<Semaphore>, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    blocking(cpu, move || {
        let _low = LowPriority::begin();
        work()
    })
    .await
}

/// Run `work` on a thread of its own, once `slots` has room.
async fn blocking<T: Send + 'static>(slots: &Arc<Semaphore>, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let permit = slots.clone().acquire_owned().await.map_err(|_| Error::Cancelled)?;
    let run = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    });
    run.await.map_err(|e| if e.is_panic() { std::panic::resume_unwind(e.into_panic()) } else { Error::Cancelled })
}

async fn download(cdn: &Cdn, w: &Work, progress: &Progress, net: &Semaphore, cpu: &Arc<Semaphore>, ended: &Semaphore) -> Result<Vec<u8>> {
    let mut last = None;
    for _ in 0..3 {
        let fetch = async {
            let _connection = net.acquire().await.map_err(|_| Error::Cancelled)?;
            cdn.chunk(w.depot, &w.chunk.sha).await
        };
        let raw = until_ended(ended, fetch).await.unwrap_or(Err(Error::Cancelled))?;
        let len = raw.len() as u64;
        let (key, sha) = (w.key.clone(), w.chunk.sha.clone());
        let unpacked = on_cpu(cpu, move || chunk::decode(&raw, &key).map(|data| chunk::verify(&data, &sha).then_some(data))).await?;
        match unpacked {
            Ok(Some(data)) => {
                progress.downloaded.fetch_add(len, Ordering::Relaxed);
                if progress.limit_kbps.load(Ordering::Relaxed) != 0 {
                    until_ended(ended, throttle(progress, len)).await;
                }
                return Ok(data);
            }
            Ok(None) => last = Some(Error::Format(format!("chunk {} failed verification", chunk::hex(&w.chunk.sha)))),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or(Error::NoServers))
}

/// Wait for `work`, or `None` once the download has ended. What is ready at
/// that very moment still counts: a chunk that arrived isn't thrown away.
async fn until_ended<T>(ended: &Semaphore, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        done = work => Some(done),
        _ = ended.acquire() => None,
    }
}

/// Hold here while the download is paused; an error once it's cancelled or
/// set aside.
async fn wait_while_paused(progress: &Progress) -> Result<()> {
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if progress.stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        if !progress.paused.load(Ordering::Relaxed) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Parallel downloads share a single schedule. Subscribe before reserving
/// a slot so a change can't be missed between calculating and waiting.
async fn throttle(progress: &Progress, bytes: u64) {
    let changed = progress.limit_changed.notified();
    if let Some(deadline) = progress.chunk_deadline(bytes, Instant::now()) {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline.into()) => {}
            _ = changed => {}
        }
    }
}

#[cfg(test)]
mod bandwidth_tests {
    use super::*;

    #[test]
    fn chunks_share_the_budget_only_until_the_rate_changes() {
        let p = Progress::default();
        let now = Instant::now();
        p.downloaded.store(20_000_000_000, Ordering::Relaxed);
        assert_eq!(p.chunk_deadline(1024, now), None);
        p.set_limit_kbps(1024);
        assert_eq!(p.chunk_deadline(1024 * 1024, now), Some(now + Duration::from_secs(1)));
        p.set_limit_kbps(1024);
        assert_eq!(p.chunk_deadline(1024 * 1024, now), Some(now + Duration::from_secs(2)));
        p.set_limit_kbps(512);
        assert_eq!(p.chunk_deadline(512 * 1024, now), Some(now + Duration::from_secs(1)));
        p.set_limit_kbps(0);
        assert_eq!(p.chunk_deadline(1024, now), None);
    }

    #[tokio::test]
    async fn restoring_the_limit_releases_waiting_chunks() {
        let p = Progress::default();
        p.set_limit_kbps(256);
        let wait = throttle(&p, 16 * 1024 * 1024);
        tokio::pin!(wait);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        p.set_limit_kbps(0);
        assert!(wait.as_mut().poll(&mut cx).is_ready());
    }
}

fn read_range(path: &Path, offset: u64, len: usize) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return None;
    }
    let mut f = fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Write `data` at `offset` on an already-open file handle using OS-buffered
/// positioned writes (no per-chunk open/close or `FILE_FLAG_WRITE_THROUGH`, #355).
fn write_at_handle(file: &fs::File, mut offset: u64, mut data: &[u8]) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !data.is_empty() {
            let n = file.seek_write(data, offset)?;
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
            }
            data = &data[n..];
            offset += n as u64;
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        while !data.is_empty() {
            let n = file.write_at(data, offset)?;
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
            }
            data = &data[n..];
            offset += n as u64;
        }
        Ok(())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let mut f = file;
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(data)?;
        Ok(())
    }
}

/// What Windows doesn't need: links inside the game (macOS app bundles are
/// full of them) and permission to run its programs.
#[cfg(unix)]
fn unix_finish(dir: &Path, jobs: &[DepotJob]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for f in jobs.iter().flat_map(|j| &j.manifest.files) {
        if let Some(target) = &f.link {
            let path = resolve_inside_opts(dir, &f.name, true)?;
            let target = target.replace('\\', "/");
            validate_symlink_target(dir, &path, &target)?;
            if fs::read_link(&path).is_ok_and(|t| t == Path::new(&target)) {
                continue;
            }
            if let Ok(m) = fs::symlink_metadata(&path) {
                if m.is_dir() && !m.file_type().is_symlink() {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
                ensure_real_dir(parent)?;
            }
            std::os::unix::fs::symlink(&target, &path)?;
        } else if !f.directory && (f.executable || is_bundle_program(&f.name)) {
            let path = resolve_inside(dir, &f.name)?;
            if let Ok(m) = fs::symlink_metadata(&path)
                && !is_symlink_or_reparse(&m)
                && m.is_file()
            {
                let mode = m.permissions().mode();
                if mode & 0o111 != 0o111 {
                    fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o755))?;
                }
            }
        }
    }
    Ok(())
}

/// The program inside a macOS app bundle (`X.app/Contents/MacOS/X`); some
/// depots don't flag it as executable.
#[cfg(unix)]
fn is_bundle_program(name: &str) -> bool {
    let name = name.replace('\\', "/");
    name.split('/').collect::<Vec<_>>().windows(3).any(|w| w[0].ends_with(".app") && w[1] == "Contents" && w[2] == "MacOS")
}

fn finish_file(path: &Path) -> Result<()> {
    let part = part_path(path);
    ensure_not_symlink(&part)?;
    ensure_not_symlink(path)?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    fs::rename(&part, path)?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::manifest::{FileEntry, Manifest};

    fn entry(name: &str, executable: bool, link: Option<&str>) -> FileEntry {
        FileEntry { name: name.into(), size: 0, sha: Vec::new(), chunks: Vec::new(), directory: false, executable, install_script: false, link: link.map(String::from) }
    }

    #[test]
    fn finds_bundle_programs() {
        assert!(is_bundle_program("Human.app/Contents/MacOS/Human"));
        assert!(!is_bundle_program("Human.app/Contents/Resources/icon.icns"));
        assert!(!is_bundle_program("game.sh"));
    }

    #[test]
    fn links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sir-unix-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("G.app/Contents/MacOS")).unwrap();
        fs::create_dir_all(dir.join("Lib.framework/Versions/A")).unwrap();
        for f in ["G.app/Contents/MacOS/G", "run.sh", "data.txt"] {
            fs::write(dir.join(f), b"x").unwrap();
            fs::set_permissions(dir.join(f), fs::Permissions::from_mode(0o644)).unwrap();
        }
        let manifest = Manifest {
            files: vec![
                entry("G.app/Contents/MacOS/G", false, None),
                entry("run.sh", true, None),
                entry("data.txt", false, None),
                entry("Lib.framework/Versions/Current", false, Some("A")),
            ],
            ..Default::default()
        };
        let jobs = vec![DepotJob { depot: 1, manifest, key: Vec::new(), old: None }];
        unix_finish(&dir, &jobs).unwrap();
        // Twice is fine (updates run it again).
        unix_finish(&dir, &jobs).unwrap();
        let mode = |f: &str| fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("G.app/Contents/MacOS/G"), 0o755);
        assert_eq!(mode("run.sh"), 0o755);
        assert_eq!(mode("data.txt"), 0o644);
        assert_eq!(fs::read_link(dir.join("Lib.framework/Versions/Current")).unwrap(), Path::new("A"));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;

    const CHUNK: usize = 1000;

    fn chunk_data(i: usize) -> Vec<u8> {
        (0..CHUNK).map(|b| (b * 7 + i * 31) as u8).collect()
    }

    fn sha(data: &[u8]) -> Vec<u8> {
        Sha1::digest(data).to_vec()
    }

    fn entry(name: &str, chunks: &[usize]) -> FileEntry {
        let data: Vec<u8> = chunks.iter().flat_map(|&i| chunk_data(i)).collect();
        FileEntry {
            name: name.into(),
            size: data.len() as u64,
            sha: sha(&data),
            chunks: chunks
                .iter()
                .enumerate()
                .map(|(n, &i)| Chunk { sha: sha(&chunk_data(i)), offset: (n * CHUNK) as u64, size: CHUNK as u32, compressed: CHUNK as u32 })
                .collect(),
            directory: false,
            executable: false,
            install_script: false,
            link: None,
        }
    }

    /// A game of one file made of chunks 0, 1 and 2. There's no network: a
    /// chunk can only come from `old.bin` (the "installed version"), which
    /// holds the chunks listed in `have`.
    fn job(dir: &Path, have: &[usize]) -> DepotJob {
        let old = entry("old.bin", have);
        let data: Vec<u8> = have.iter().flat_map(|&i| chunk_data(i)).collect();
        fs::write(dir.join("old.bin"), data).unwrap();
        let manifest = Manifest { files: vec![entry("game.bin", &[0, 1, 2])], ..Default::default() };
        DepotJob { depot: 1, manifest, key: Vec::new(), old: Some(Manifest { files: vec![old], ..Default::default() }) }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sir-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn run(dir: &Path, have: &[usize]) -> Result<Report> {
        install(Arc::new(Cdn::new(Vec::new())), dir, vec![job(dir, have)], Arc::new(Progress::default())).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_interrupted_download_resumes_where_it_was() {
        let dir = temp("resume-run");
        // Chunk 2 can't be had: the download stops, chunks 0 and 1 are on disk.
        assert!(run(&dir, &[0, 1]).await.is_err());
        let fp = resume::fingerprint(&entry("game.bin", &[0, 1, 2]));
        let FileState::Partial(bits) = &Record::load(&dir).files[&fp] else { panic!("no record") };
        assert_eq!((bits.get(0), bits.get(1), bits.get(2)), (true, true, false));

        // Next time only chunk 2 is fetched; the rest is taken as done.
        let r = run(&dir, &[2]).await.unwrap();
        assert_eq!(r.resumed_bytes, 2 * CHUNK as u64);
        assert_eq!(r.reused_bytes, CHUNK as u64);
        let want: Vec<u8> = (0..3).flat_map(chunk_data).collect();
        assert_eq!(fs::read(dir.join("game.bin")).unwrap(), want);
        // Finished: nothing left behind.
        assert!(!Record::path(&dir).exists());
        assert!(!dir.join("game.bin.sirpart").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failure_keeps_the_chunks_under_way() {
        let dir = temp("under-way");
        // All three start together: chunk 2 fails while 0 and 1 are read.
        let progress = Arc::new(Progress::default());
        progress.concurrency.store(4, Ordering::Relaxed);
        let result = install(Arc::new(Cdn::new(Vec::new())), &dir, vec![job(&dir, &[0, 1])], progress).await;
        assert!(matches!(result, Err(Error::NoServers)), "{result:?}");
        let fp = resume::fingerprint(&entry("game.bin", &[0, 1, 2]));
        let saved = Record::load(&dir);
        let Some(FileState::Partial(bits)) = saved.files.get(&fp) else { panic!("no record") };
        assert_eq!((bits.get(0), bits.get(1), bits.get(2)), (true, true, false));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_record_without_its_file_is_ignored() {
        let dir = temp("stale");
        assert!(run(&dir, &[0, 1]).await.is_err());
        // The unfinished file went away (cleaned up, say): start over.
        fs::remove_file(dir.join("game.bin.sirpart")).unwrap();
        let r = run(&dir, &[0, 1, 2]).await.unwrap();
        assert_eq!(r.resumed_bytes, 0);
        assert_eq!(r.reused_bytes, 3 * CHUNK as u64);
        let want: Vec<u8> = (0..3).flat_map(chunk_data).collect();
        assert_eq!(fs::read(dir.join("game.bin")).unwrap(), want);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn notes_only_chunks_that_reached_the_disk() {
        let dir = temp("checkpoint");
        let files = [entry("a.bin", &[0, 1]), entry("gone.bin", &[0])].map(|f| Planned {
            path: dir.join(&f.name),
            print: resume::fingerprint(&f),
            left: f.chunks.len(),
            entry: f,
            in_place: false,
            old_len: 0,
            changes: Vec::new(),
        });
        let prints = files.each_ref().map(|f| f.print);
        fs::write(dir.join("a.bin.sirpart"), vec![0u8; 2 * CHUNK]).unwrap();
        let cp = Checkpoint::new(&dir, Record::default(), &files);
        cp.wrote(0, 1);
        // Its file can't be opened, so it can't have been flushed.
        cp.wrote(1, 0);
        cp.save(false);
        let saved = Record::load(&dir);
        let FileState::Partial(bits) = &saved.files[&prints[0]] else { panic!() };
        assert!(bits.get(1) && !bits.get(0));
        assert!(!saved.files.contains_key(&prints[1]));
        // Once closed, nothing more is written.
        cp.close();
        cp.wrote(0, 0);
        cp.save(true);
        assert_eq!(Record::load(&dir), saved);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    fn empty_file(name: &str) -> FileEntry {
        FileEntry {
            name: name.into(),
            size: 0,
            sha: Sha1::digest(b"").to_vec(),
            chunks: vec![],
            directory: false,
            executable: false,
            install_script: false,
            link: None,
        }
    }

    #[tokio::test]
    async fn rejects_traversal_reserved_and_sirpart_manifest_names() {
        let root = std::env::temp_dir().join(format!("sir-aur02-trav-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("game");
        fs::create_dir_all(&dir).unwrap();
        let cdn = Arc::new(Cdn::new(vec![]));

        let mut bad_names = vec![
            "../escaped.txt",
            "sub/../../escaped.txt",
            r"..\escaped.txt",
            "./dot.txt",
            "sub/./dot.txt",
            "/abs_escaped.txt",
            r"\abs_escaped.txt",
            "bad\0name.txt",
            "game.exe.sirpart",
            "GAME.EXE.SIRPART",
            ".sirresume",
            ".sirresume.tmp",
            ".sirjournal",
        ];
        // Only Windows can't hold these (Mac and Linux depots ship them).
        if cfg!(windows) {
            bad_names.extend([r"C:\evil.dll", "C:evil.dll", "CON", "sub/NUL.txt", "com1.bin", "trailing.", "trailing "]);
        }
        for bad in bad_names {
            let m = Manifest { depot: 1, gid: 1, files: vec![empty_file(bad)], ..Default::default() };
            let job = DepotJob { depot: 1, manifest: m, key: vec![0; 32], old: None };
            let res = install(cdn.clone(), &dir, vec![job], Arc::new(Progress::default())).await;
            assert!(res.is_err(), "expected {bad:?} to be rejected");
        }
        assert!(!root.join("escaped.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_symlink_escape_on_install() {
        let root = std::env::temp_dir().join(format!("sir-aur02-sym-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("game");
        let outside = root.join("outside");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("sub")).unwrap();
        let cdn = Arc::new(Cdn::new(vec![]));

        let m = Manifest { depot: 1, gid: 1, files: vec![empty_file("sub/pwn.txt")], ..Default::default() };
        let job = DepotJob { depot: 1, manifest: m, key: vec![0; 32], old: None };
        let res = install(cdn, &dir, vec![job], Arc::new(Progress::default())).await;
        assert!(res.is_err(), "expected symlink ancestor write to be rejected");
        assert!(!outside.join("pwn.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use crate::cdn::Server;
    use std::net::TcpListener;

    /// A content server that hangs up on every connection, and counts them.
    fn broken_server() -> (Arc<Cdn>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                count.fetch_add(1, Ordering::Relaxed);
                drop(stream);
            }
        });
        (Arc::new(Cdn::new(vec![Server { host, https: true, load: 0.0 }])), hits)
    }

    /// One file made of `chunks` one-byte chunks.
    fn job(chunks: u64) -> DepotJob {
        let file = FileEntry {
            name: "game.bin".into(),
            size: chunks,
            sha: vec![1; 20],
            chunks: (0..chunks).map(|i| Chunk { sha: vec![i as u8; 20], offset: i, size: 1, compressed: 1 }).collect(),
            directory: false,
            executable: false,
            install_script: false,
            link: None,
        };
        DepotJob { depot: 1, manifest: Manifest { files: vec![file], ..Default::default() }, key: vec![0; 32], old: None }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sir-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn unpacking_leaves_part_of_the_processor_free() {
        assert_eq!([1, 2, 4, 8, 16, 32].map(unpack_threads), [1, 1, 3, 6, 12, 12]);
    }

    #[cfg(windows)]
    #[test]
    fn unpacking_yields_to_other_programs() {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL};
        let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
        let low = LowPriority::begin();
        assert_eq!(priority(), THREAD_PRIORITY_BELOW_NORMAL);
        drop(low);
        assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
    }

    #[tokio::test]
    async fn chunks_unpack_side_by_side() {
        // Each waits for the other: one after another, they'd never finish.
        let cpu = Arc::new(Semaphore::new(2));
        let (a, b) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let meet = |mine: Arc<AtomicBool>, other: Arc<AtomicBool>| {
            move || {
                mine.store(true, Ordering::SeqCst);
                let started = Instant::now();
                while !other.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other.load(Ordering::SeqCst)
            }
        };
        let (x, y) = tokio::join!(on_cpu(&cpu, meet(a.clone(), b.clone())), on_cpu(&cpu, meet(b, a)));
        assert!(x.unwrap() && y.unwrap());
    }

    #[tokio::test]
    async fn gives_up_at_the_first_failed_chunk() {
        let (cdn, hits) = broken_server();
        let dir = temp_dir("fail-fast");
        let progress = Arc::new(Progress::default());
        progress.concurrency.store(4, Ordering::Relaxed);
        let started = Instant::now();
        let result = install(cdn, &dir, vec![job(40)], progress).await;
        let hits = hits.load(Ordering::Relaxed);
        println!("{hits} connections in {:.1?}", started.elapsed());
        let _ = fs::remove_dir_all(&dir);
        assert!(matches!(result, Err(Error::Http(_))), "{result:?}");
        // 4 chunks in flight, 5 attempts each; the other 36 are never started.
        assert!(hits <= 24, "kept downloading after a failure: {hits} connections");
    }

    #[tokio::test]
    async fn a_failure_while_paused_is_retried_not_fatal() {
        let (cdn, _) = broken_server();
        let dir = temp_dir("paused");
        let progress = Arc::new(Progress::default());
        progress.concurrency.store(4, Ordering::Relaxed);
        let (at, shared) = (dir.clone(), progress.clone());
        let task = tokio::spawn(async move { install(cdn, &at, vec![job(8)], shared).await });
        // Paused (as on a lost connection) while the first requests still run.
        tokio::time::sleep(Duration::from_millis(500)).await;
        progress.paused.store(true, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(6)).await;
        let finished_while_paused = task.is_finished();
        progress.cancel.store(true, Ordering::Relaxed);
        let result = task.await.unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(!finished_while_paused, "failed while paused: {result:?}");
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    }
}
