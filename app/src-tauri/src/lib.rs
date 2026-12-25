//! VibeTree desktop app: Tauri commands over `vt-core`.

mod applog;
pub mod cleanup_cmds;
mod dupe_cmds;
mod elevate;
mod grew_cmds;
pub mod helper;
mod perf;
mod shell;
pub mod tidy_cmds;
pub mod uninstall;

use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, Response};
use tauri::State;
use vt_core::model::{F_GONE, NONE};
use vt_core::{analyze, mft, protect, snapshot, treemap, walk, win, Progress, Tree};

#[derive(Default)]
pub struct Inner {
    pub tree: RwLock<Option<Tree>>,
    /// Bumped whenever `tree` is replaced, so work that dropped the lock can tell its
    /// node ids now point into a different tree.
    pub gen: AtomicU64,
    /// Where the tree came from: a [`LIVE`] scan, a [`FILE`] the user opened, or the [`RECENT`]
    /// scan reopened from the history. The last two may describe another day or another PC, so
    /// nothing is removed or changed on the strength of them.
    source: AtomicU8,
    progress: Mutex<Option<Arc<Progress>>>,
    scanning: AtomicBool,
    recycling: AtomicBool,
    pub cleaning: AtomicBool,
    /// The last cleanup scan's rules, for the planner to reuse instead of measuring again.
    pub rules: Mutex<Option<Vec<vt_core::cleanup::Item>>>,
    pub apps: uninstall::AppsState,
    perf: perf::PerfState,
    grew: grew_cmds::GrewState,
    dupes: dupe_cmds::DupeState,
    pub tidy: tidy_cmds::TidyState,
}

pub type Shared = Arc<Inner>;

/// [`Inner::source`]: scanned in this session.
pub const LIVE: u8 = 0;
/// [`Inner::source`]: a snapshot file the user opened.
pub const FILE: u8 = 1;
/// [`Inner::source`]: the newest history entry, which leaves out small files and folders.
pub const RECENT: u8 = 2;

impl Inner {
    /// `source`: [`LIVE`], [`FILE`] or [`RECENT`].
    pub fn set_tree(&self, t: Tree, source: u8) -> Res<()> {
        let mut g = self.tree.write().map_err(err)?;
        *g = Some(t);
        self.source.store(source, Release);
        self.gen.fetch_add(1, Release);
        Ok(())
    }
}

pub const SAVED: &str = "This is a saved scan, so VibeTree only shows it. Scan again to remove or change anything.";

/// Refuses work that changes files when the tree is a scan opened from a file.
pub fn live(s: &Shared) -> Res<()> {
    if s.source.load(Acquire) == LIVE {
        Ok(())
    } else {
        Err(SAVED.into())
    }
}

/// The tree if it was scanned in this session. Sizes and lists of things to remove are never
/// taken from an older one.
pub fn live_tree<'a>(g: &'a Option<Tree>, s: &Shared) -> Option<&'a Tree> {
    g.as_ref().filter(|_| s.source.load(Acquire) == LIVE)
}

/// Runs `f` with the tree if it was scanned in this session. Without one the lock is released
/// first: `f` then measures the disk, and a scan that finishes meanwhile must not wait for it.
pub fn with_live_tree<T>(s: &Shared, f: impl FnOnce(Option<&Tree>) -> T) -> Res<T> {
    let g = s.tree.read().map_err(err)?;
    if live_tree(&g, s).is_none() {
        drop(g);
        return Ok(f(None));
    }
    Ok(f(live_tree(&g, s)))
}

/// True only when `p` definitely does not exist on disk (`NotFound`). Permission errors,
/// sharing violations, or dropped network shares return `false` so live items aren't
/// falsely removed from the tree.
pub fn is_gone_on_disk(p: &str) -> bool {
    matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Marks one kind of work as running until dropped, even if that work panics.
pub struct Busy {
    s: Shared,
    flag: fn(&Inner) -> &AtomicBool,
}

impl Busy {
    /// `None` if that kind of work is already running.
    pub fn claim(s: &Shared, flag: fn(&Inner) -> &AtomicBool) -> Option<Busy> {
        (!flag(s).swap(true, Relaxed)).then(|| Busy { s: s.clone(), flag })
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        (self.flag)(&self.s).store(false, Relaxed);
    }
}

/// A node id together with the path the UI saw for it. Destructive commands act only if the
/// id still names that path, so a rescan between choosing and confirming can't redirect them.
#[derive(Deserialize, Clone, Debug)]
pub struct IdPath {
    pub id: u32,
    pub path: String,
}

type Res<T> = Result<T, String>;

/// An error for the UI, also written to the log.
fn err(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    applog::error(&s);
    s
}

#[derive(Serialize)]
pub struct NodeDto {
    id: u32,
    name: String,
    alloc: u64,
    size: u64,
    files: u32,
    mtime: i64,
    flags: u16,
    dir: bool,
    kids: u32,
    parent: Option<u32>,
    /// File category for colour (255 for folders).
    cat: u8,
    /// Why it can't be moved to the Recycle Bin, for Windows' own files and folders.
    keep: Option<&'static str>,
}

fn node_dto(t: &Tree, i: u32) -> NodeDto {
    let dir = t.is_dir(i);
    NodeDto {
        id: i,
        name: t.name(i),
        alloc: t.alloc(i),
        size: t.size(i),
        files: t.files(i),
        mtime: t.mtime(i),
        flags: t.flags(i),
        dir,
        kids: t.children(i).filter(|&c| t.flags(c) & F_GONE == 0).count() as u32,
        parent: Some(t.parent(i)).filter(|&p| p != NONE),
        cat: if dir { 255 } else { analyze::category_of(t, i) as u8 },
        keep: protect::refusal(&t.path(i)),
    }
}

fn with_tree<T>(s: &Shared, f: impl FnOnce(&Tree) -> T) -> Res<T> {
    let g = s.tree.read().map_err(err)?;
    let t = g.as_ref().ok_or("Nothing scanned yet")?;
    Ok(f(t))
}

fn check(t: &Tree, id: u32) -> Res<()> {
    if (id as usize) < t.len() {
        Ok(())
    } else {
        Err("Unknown item".into())
    }
}

// ---------- volumes & scanning ----------

#[derive(Serialize)]
struct EnvDto {
    elevated: bool,
    volumes: Vec<win::Volume>,
}

/// Async: asking a disconnected network drive for its label can take many seconds.
#[tauri::command]
async fn environment() -> Res<EnvDto> {
    tauri::async_runtime::spawn_blocking(|| EnvDto { elevated: win::is_elevated(), volumes: win::volumes() }).await.map_err(err)
}

#[derive(Serialize, Clone)]
struct ProgressDto {
    /// "walk", "approve", "table", "build"
    phase: &'static str,
    files: u64,
    dirs: u64,
    bytes: u64,
    records: u64,
    records_total: u64,
    current: String,
}

#[derive(Serialize)]
struct SummaryDto {
    root: NodeDto,
    meta: vt_core::ScanMeta,
    nodes: usize,
    /// `file` or `recent` when this isn't a scan from this session, so the UI can say how old
    /// it is and offer a new scan instead of actions.
    saved: Option<&'static str>,
    /// Removing something from here deletes it for good: the drive has no Recycle Bin.
    no_bin: bool,
}

fn summary(t: &Tree, source: u8) -> SummaryDto {
    let saved = match source {
        LIVE => None,
        RECENT => Some("recent"),
        _ => Some("file"),
    };
    SummaryDto { root: node_dto(t, 0), meta: t.meta.clone(), nodes: t.len(), saved, no_bin: !win::has_recycle_bin(&t.meta.root_path) }
}

const PHASES: [&str; 4] = ["walk", "approve", "table", "build"];

#[tauri::command]
async fn scan(state: State<'_, Shared>, target: String, fast: bool, on_progress: Channel<ProgressDto>) -> Res<SummaryDto> {
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.scanning).ok_or("A scan is already running.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        do_scan(&shared, &target, fast, on_progress)
    })
    .await
    .map_err(err)?
}

/// Sets the flag when dropped, so the progress ticker stops even if the scan panics.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

fn do_scan(shared: &Shared, target: &str, fast: bool, ch: Channel<ProgressDto>) -> Res<SummaryDto> {
    let started = std::time::Instant::now();
    let progress = Arc::new(Progress::default());
    *shared.progress.lock().map_err(err)? = Some(progress.clone());
    let phase = Arc::new(AtomicU8::new(if fast { 2 } else { 0 }));
    let done = Arc::new(AtomicBool::new(false));
    let ticker = {
        let (p, ph, d) = (progress.clone(), phase.clone(), done.clone());
        std::thread::spawn(move || {
            while !d.load(Relaxed) {
                let _ = ch.send(ProgressDto {
                    phase: PHASES[ph.load(Relaxed) as usize],
                    files: p.files.load(Relaxed),
                    dirs: p.dirs.load(Relaxed),
                    bytes: p.bytes.load(Relaxed),
                    records: p.records.load(Relaxed),
                    records_total: p.records_total.load(Relaxed),
                    current: p.current.lock().map(|c| c.clone()).unwrap_or_default(),
                });
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        })
    };
    let result = {
        let _stop = SetOnDrop(done);
        if fast {
            // A fast scan reads a whole NTFS volume: the target must be a drive, like `D:` or `D:\`.
            let t = target.as_bytes();
            let drive = matches!(t, [l, b':'] | [l, b':', b'\\'] if l.is_ascii_alphabetic());
            if !drive {
                Err(anyhow::anyhow!("A fast scan needs a drive, like D:."))
            } else {
                let letter = (t[0] as char).to_ascii_uppercase();
                if win::is_elevated() {
                    mft::scan_volume(letter, &progress)
                } else {
                    fast_elevated(letter, &progress, &phase)
                }
            }
        } else {
            walk::scan(target, &progress)
        }
    };
    let _ = ticker.join();
    *shared.progress.lock().map_err(err)? = None;
    // Only the drive goes in the log, never the folder that was scanned.
    let what = match (fast, target.as_bytes()) {
        (true, _) => format!("fast scan of {}:", target.chars().next().unwrap_or('?').to_ascii_uppercase()),
        (false, [l, b':', ..]) => format!("folder scan on {}:", (*l as char).to_ascii_uppercase()),
        (false, _) => "folder scan on a network path".to_string(),
    };
    let secs = started.elapsed().as_secs_f64();
    let tree = result.map_err(|e| {
        let msg = format!("{e:#}");
        if progress.cancel.load(Relaxed) {
            applog::info(format!("{what} cancelled after {secs:.1} s"));
        } else {
            applog::error(format!("{what} failed after {secs:.1} s: {msg}"));
        }
        msg
    })?;
    let s = summary(&tree, LIVE);
    applog::info(format!("{what} {} entries, {:.1} GB allocated, {secs:.1} s ({})", s.nodes, s.root.alloc as f64 / 1e9, s.meta.mode));
    grew_cmds::remember(&tree);
    shared.set_tree(tree, LIVE)?;
    Ok(s)
}

/// How long to wait for the elevated file-table reader before giving up on it.
const FAST_SCAN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60 * 60);

fn fast_elevated(letter: char, progress: &Progress, phase: &AtomicU8) -> anyhow::Result<Tree> {
    let job = elevate::Job::new(&format!("fast-{letter}"))?;
    phase.store(1, Relaxed);
    let proc = elevate::run_helper(&["--vt-fast-scan".into(), letter.to_string(), job.out.to_string_lossy().into_owned()])?;
    phase.store(2, Relaxed);
    let deadline = std::time::Instant::now() + FAST_SCAN_TIMEOUT;
    let code = loop {
        if let Some(c) = proc.poll(150) {
            break c;
        }
        if progress.cancel.load(Relaxed) {
            let _ = std::fs::write(job.cancel_marker(), b"1");
        }
        if std::time::Instant::now() > deadline {
            let _ = std::fs::write(job.cancel_marker(), b"1");
            anyhow::bail!("The fast scan didn't finish within an hour. Try a regular scan.");
        }
        if let Ok(s) = std::fs::read_to_string(job.out.join("progress")) {
            let mut it = s.split_whitespace().filter_map(|v| v.parse::<u64>().ok());
            if let (Some(r), Some(t)) = (it.next(), it.next()) {
                progress.records.store(r, Relaxed);
                progress.records_total.store(t, Relaxed);
            }
        }
    };
    let rename_error = std::fs::read_to_string(job.out.join("rename-error")).ok();
    if let Some(r) = &rename_error {
        eprintln!("fast scan helper couldn't rename: {r}");
    }
    if code == elevate::LOST {
        anyhow::bail!("The administrator helper stopped before the scan finished.{}", proc.note_suffix());
    }
    if code != 0 {
        let msg = std::fs::read_to_string(job.out.join("error")).unwrap_or_else(|e| {
            // Say what is there, since the folder goes when `job` drops.
            let names: Vec<String> = std::fs::read_dir(&job.out)
                .map(|rd| rd.flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            format!("fast scan failed (code {code}){}. Its error file couldn't be read ({e}); the output folder holds [{}].", proc.note_suffix(), names.join(", "))
        });
        match rename_error {
            Some(r) => anyhow::bail!("{msg} (rename failed: {r})"),
            None => anyhow::bail!("{msg}"),
        }
    }
    phase.store(3, Relaxed);
    snapshot::load(&job.out.join("scan.vts"))
}

#[tauri::command]
fn cancel_scan(state: State<'_, Shared>) {
    if let Ok(g) = state.progress.lock() {
        if let Some(p) = g.as_ref() {
            p.cancel.store(true, Relaxed);
        }
    }
}

#[tauri::command]
async fn current(state: State<'_, Shared>) -> Res<Option<SummaryDto>> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || Ok(with_tree(&shared, |t| summary(t, shared.source.load(Acquire))).ok())).await.map_err(err)?
}

// ---------- browsing ----------

#[derive(Serialize)]
struct ChildrenDto {
    items: Vec<NodeDto>,
    total: u32,
}

#[tauri::command]
async fn children(state: State<'_, Shared>, id: u32, limit: u32) -> Res<ChildrenDto> {
    off_ui(&state, move |t| {
        check(t, id)?;
        // Sorted by current size: removals can change the order the scan stored.
        let live = t.children_sorted(id);
        Ok(ChildrenDto { total: live.len() as u32, items: live.iter().take(limit as usize).map(|&c| node_dto(t, c)).collect() })
    })
    .await
}

#[tauri::command]
async fn node(state: State<'_, Shared>, id: u32) -> Res<NodeDto> {
    off_ui(&state, move |t| check(t, id).map(|_| node_dto(t, id))).await
}

#[tauri::command]
async fn nodes(state: State<'_, Shared>, ids: Vec<u32>) -> Res<Vec<NodeDto>> {
    off_ui(&state, move |t| Ok(ids.iter().filter(|&&i| (i as usize) < t.len()).map(|&i| node_dto(t, i)).collect())).await
}

#[tauri::command]
async fn ancestors(state: State<'_, Shared>, id: u32) -> Res<Vec<NodeDto>> {
    off_ui(&state, move |t| check(t, id).map(|_| t.ancestors(id).into_iter().map(|a| node_dto(t, a)).collect())).await
}

#[tauri::command]
async fn path_of(state: State<'_, Shared>, id: u32) -> Res<String> {
    off_ui(&state, move |t| check(t, id).map(|_| t.path(id))).await
}

#[tauri::command]
async fn find_path(state: State<'_, Shared>, path: String) -> Res<Option<u32>> {
    off_ui(&state, move |t| Ok(t.find_path(&path).filter(|&i| !t.is_gone(i)))).await
}

#[tauri::command]
async fn treemap(state: State<'_, Shared>, id: u32, w: f32, h: f32, depth: u8) -> Res<Response> {
    off_ui(&state, move |t| {
        check(t, id)?;
        let o = treemap::Opts { max_depth: depth.clamp(1, 8), now: win::now_unix(), ..Default::default() };
        Ok(Response::new(treemap::encode(&treemap::layout(t, id, w, h, &o))))
    })
    .await
}

/// Runs a read-only query on a worker thread, so long walks over a big tree never block the window.
async fn off_ui<T: Send + 'static>(s: &Shared, f: impl FnOnce(&Tree) -> Res<T> + Send + 'static) -> Res<T> {
    let shared = s.clone();
    tauri::async_runtime::spawn_blocking(move || with_tree(&shared, f)?).await.map_err(err)?
}

#[tauri::command]
async fn top_files(state: State<'_, Shared>, id: u32, n: usize) -> Res<Vec<(NodeDto, String)>> {
    off_ui(&state, move |t| {
        check(t, id)?;
        Ok(t.top_files(id, n.min(1000)).into_iter().map(|f| (node_dto(t, f), t.path(t.parent(f)))).collect())
    })
    .await
}

#[tauri::command]
async fn breakdown(state: State<'_, Shared>, id: u32) -> Res<analyze::Breakdown> {
    off_ui(&state, move |t| check(t, id).map(|_| analyze::breakdown(t, id, win::now_unix(), 40))).await
}

#[tauri::command]
async fn search(state: State<'_, Shared>, query: String, limit: usize) -> Res<Vec<(NodeDto, String)>> {
    off_ui(&state, move |t| {
        Ok(t.search(&query, limit.min(500))
            .into_iter()
            .filter(|&i| !t.is_gone(i))
            .map(|i| (node_dto(t, i), t.path(t.parent(i))))
            .collect())
    })
    .await
}

// ---------- actions ----------

#[tauri::command]
async fn reveal(state: State<'_, Shared>, id: u32) -> Res<()> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let p = with_tree(&shared, |t| check(t, id).map(|_| t.path(id)))??;
        shell::reveal(&p).map_err(err)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn reveal_path(path: String) -> Res<()> {
    tauri::async_runtime::spawn_blocking(move || shell::reveal(&path).map_err(err))
        .await
        .map_err(err)?
}

#[tauri::command]
async fn open_terminal(state: State<'_, Shared>, id: u32) -> Res<()> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let p = with_tree(&shared, |t| check(t, id).map(|_| if t.is_dir(id) { t.path(id) } else { t.path(t.parent(id)) }))??;
        shell::open_terminal(&p).map_err(err)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn open_recycle_bin() -> Res<()> {
    tauri::async_runtime::spawn_blocking(|| shell::open_recycle_bin().map_err(err))
        .await
        .map_err(err)?
}

#[derive(Serialize)]
struct RecycleDto {
    removed: Vec<u32>,
    freed: u64,
    failed: Vec<String>,
    /// The failed paths VibeTree itself refused, each with the reason.
    refused: Vec<(String, &'static str)>,
    /// Set when Windows' delete was cancelled or failed partway. The other fields still
    /// describe what actually happened on disk.
    error: Option<String>,
}

/// Moves items to the Recycle Bin. Windows asks before deleting anything too big for the bin.
/// Items whose id no longer names the path the UI showed are refused, and an item inside
/// another chosen folder is left to its folder. Windows' own files and folders are refused
/// (see [`protect::refusal`]).
#[tauri::command]
async fn recycle(state: State<'_, Shared>, items: Vec<IdPath>, permanent: bool) -> Res<RecycleDto> {
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.recycling).ok_or("Already moving items to the Recycle Bin.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        live(&shared)?;
        let mut out = RecycleDto { removed: vec![], freed: 0, failed: vec![], refused: vec![], error: None };
        let (gen, chosen): (u64, Vec<IdPath>) = with_tree(&shared, |t| {
            let gen = shared.gen.load(Acquire);
            let (ok, stale): (Vec<IdPath>, Vec<IdPath>) = items.into_iter().partition(|x| x.id != 0 && (x.id as usize) < t.len() && !t.is_gone(x.id) && t.path(x.id).eq_ignore_ascii_case(&x.path));
            out.failed.extend(stale.into_iter().map(|x| x.path));
            (gen, ok)
        })?;
        let (chosen, kept): (Vec<IdPath>, Vec<IdPath>) = chosen.into_iter().partition(|x| protect::refusal(&x.path).is_none());
        for x in kept {
            out.refused.extend(protect::refusal(&x.path).map(|why| (x.path.clone(), why)));
            out.failed.push(x.path);
        }
        // The page must have said so first; otherwise the bin was promised and nothing is touched.
        let (chosen, no_bin): (Vec<IdPath>, Vec<IdPath>) = chosen.into_iter().partition(|x| permanent || win::has_recycle_bin(&x.path));
        for x in no_bin {
            out.refused.push((x.path.clone(), "This drive has no Recycle Bin, so removing it would delete it for good"));
            out.failed.push(x.path);
        }
        let top = outermost(chosen);
        let paths: Vec<String> = top.iter().map(|x| x.path.clone()).collect();
        if let Err(e) = shell::recycle(&paths) {
            out.error = Some(e.to_string());
        }
        // Reconcile with the disk whatever happened: some items may have moved before a cancel.
        // Checked before taking the lock: on a share that dropped, each check can take a while,
        // and the window's own commands wait on the tree.
        let gone: Vec<bool> = top.iter().map(|x| is_gone_on_disk(&x.path)).collect();
        let mut g = shared.tree.write().map_err(err)?;
        let mut t = g.as_mut().filter(|_| shared.gen.load(Acquire) == gen);
        for (x, gone) in top.into_iter().zip(gone) {
            if gone {
                if let Some(t) = t.as_deref_mut() {
                    // Already gone with a folder above it: its bytes were counted there.
                    if !t.is_gone(x.id) {
                        // A hard-linked file's other names keep its bytes on disk.
                        out.freed += t.alloc(x.id).saturating_sub(t.shared_alloc(x.id));
                        t.remove(x.id);
                    }
                }
                out.removed.push(x.id);
            } else {
                out.failed.push(x.path);
            }
        }
        Ok(out)
    })
    .await
    .map_err(err)?
}

/// The chosen items with any item inside another chosen folder (or named twice) left out,
/// so Windows is never asked to move a folder and then something it already moved.
/// Paths compare by component and ignore case: `c:\a-old` is not inside `c:\a`.
fn outermost(chosen: Vec<IdPath>) -> Vec<IdPath> {
    let key = |p: &str| -> Vec<String> { p.trim_end_matches('\\').to_ascii_lowercase().split('\\').map(String::from).collect() };
    // Sorted by components, everything inside a folder directly follows that folder.
    let mut keyed: Vec<(Vec<String>, IdPath)> = chosen.into_iter().map(|x| (key(&x.path), x)).collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut top: Vec<IdPath> = Vec::with_capacity(keyed.len());
    let mut kept: Option<Vec<String>> = None;
    for (k, x) in keyed {
        if kept.as_ref().is_some_and(|a| k.starts_with(a)) {
            continue;
        }
        kept = Some(k);
        top.push(x);
    }
    top
}

#[derive(Serialize)]
struct WasteLensesDto {
    installers: Vec<analyze::StaleInstaller>,
    archives: Vec<analyze::ArchivePair>,
}

/// Pure-Tree hidden-waste lenses: stale Downloads/Desktop installers and extracted archive pairs.
#[tauri::command]
async fn waste_lenses(state: State<'_, Shared>) -> Res<WasteLensesDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        live(&shared)?;
        let now = win::now_unix();
        let installed = shared.apps.cached_names();
        with_tree(&shared, |t| {
            let (installers, archives) = analyze::waste(t, &installed, now);
            WasteLensesDto { installers, archives }
        })
    })
    .await
    .map_err(err)?
}

#[derive(Serialize)]
struct SystemSpaceDto {
    mode: String,
    volume_total: u64,
    volume_used: u64,
    scanned: u64,
    /// Space Windows reports used on the volume that isn't in `scanned` (e.g. NTFS metadata,
    /// or on non-admin walk scans: System Volume Information / VSS restore points and other users' Recycle Bins).
    unaccounted: u64,
    hiberfil: u64,
    pagefile: u64,
    svi: u64,
    /// True when `hiberfil`, `pagefile`, and `svi` are already counted inside `scanned` (MFT mode).
    system_files_in_scan: bool,
}

/// Strictly informational breakdown of volume space vs scanned space (zero UAC prompts).
#[tauri::command]
async fn system_space_audit(state: State<'_, Shared>) -> Res<SystemSpaceDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_tree(&shared, |t| {
            let root = t.meta.root_path.trim_end_matches('\\');
            let drive_prefix = if root.len() == 2 && root.as_bytes()[1] == b':' { Some(root) } else { None };
            let find_alloc = |name: &str| {
                drive_prefix
                    .and_then(|d| t.find_path(&format!("{d}\\{name}")))
                    .filter(|&i| !t.is_gone(i))
                    .map(|i| t.alloc(i))
                    .unwrap_or(0)
            };
            let hiberfil = find_alloc("hiberfil.sys");
            let pagefile = find_alloc("pagefile.sys").saturating_add(find_alloc("swapfile.sys"));
            let svi = find_alloc("System Volume Information");
            let volume_total = t.meta.volume_total;
            let volume_used = volume_total.saturating_sub(t.meta.volume_free);
            let scanned = t.alloc(0);
            let unaccounted = volume_used.saturating_sub(scanned);
            let system_files_in_scan = t.meta.mode == "mft";
            SystemSpaceDto { mode: t.meta.mode.clone(), volume_total, volume_used, scanned, unaccounted, hiberfil, pagefile, svi, system_files_in_scan }
        })
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn save_snapshot(state: State<'_, Shared>, path: String) -> Res<()> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || with_tree(&shared, |t| snapshot::save(t, std::path::Path::new(&path)).map_err(err))?)
        .await
        .map_err(err)?
}

#[tauri::command]
async fn open_snapshot(state: State<'_, Shared>, path: String) -> Res<SummaryDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let t = snapshot::load(std::path::Path::new(&path)).map_err(|e| format!("{e:#}"))?;
        let s = summary(&t, FILE);
        shared.set_tree(t, FILE)?;
        Ok(s)
    })
    .await
    .map_err(err)?
}

/// Shows the last finished scan again when the app starts, from the history. `None` when
/// there is none, or when a scan is already loaded or running.
#[tauri::command]
async fn reopen_last(state: State<'_, Shared>) -> Res<Option<SummaryDto>> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let idle = |s: &Shared| -> Res<bool> { Ok(!s.scanning.load(Acquire) && s.tree.read().map_err(err)?.is_none()) };
        if !idle(&shared)? {
            return Ok(None);
        }
        let Some(t) = grew_cmds::last() else { return Ok(None) };
        if !idle(&shared)? {
            return Ok(None);
        }
        let s = summary(&t, RECENT);
        shared.set_tree(t, RECENT)?;
        Ok(Some(s))
    })
    .await
    .map_err(err)?
}

pub fn run() {
    applog::log_panics();
    applog::info(format!(
        "VibeTree {} started as {} (pid {})",
        env!("CARGO_PKG_VERSION"),
        if win::is_elevated() { "administrator" } else { "standard user" },
        std::process::id()
    ));
    let shared: Shared = Arc::new(Inner::default());
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            environment,
            scan,
            cancel_scan,
            current,
            children,
            node,
            nodes,
            ancestors,
            path_of,
            find_path,
            treemap,
            top_files,
            breakdown,
            search,
            reveal,
            reveal_path,
            open_terminal,
            open_recycle_bin,
            recycle,
            waste_lenses,
            system_space_audit,
            save_snapshot,
            open_snapshot,
            reopen_last,
            grew_cmds::history_list,
            grew_cmds::grew_select,
            grew_cmds::grew_rows,
            grew_cmds::grew_hotspots,
            grew_cmds::history_clear,
            dupe_cmds::dupes_find,
            dupe_cmds::dupes_cancel,
            dupe_cmds::dupes_hardlink,
            cleanup_cmds::cleanup_scan,
            cleanup_cmds::cleanup_drivers,
            cleanup_cmds::cleanup_plan,
            cleanup_cmds::cleanup_run,
            cleanup_cmds::project_artifacts,
            cleanup_cmds::cleanup_suggestions,
            cleanup_cmds::wof_compress_folder,
            cleanup_cmds::uncompress_folder,
            uninstall::apps_list,
            uninstall::apps_uninstall,
            uninstall::apps_queue_status,
            tidy_cmds::leftovers_scan,
            tidy_cmds::leftovers_remove,
            tidy_cmds::regcheck_scan,
            tidy_cmds::regcheck_fix,
            perf::perf_poll,
            perf::perf_record,
            perf::perf_stop_recording,
            perf::perf_clear_report,
            perf::perf_startup,
            perf::open_settings,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VibeTree");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycle_keeps_only_outermost_items() {
        let ip = |id: u32, path: &str| IdPath { id, path: path.into() };
        // Byte order puts "c:\a-old" between "c:\a" and "c:\a\x"; the child must still go.
        let top = outermost(vec![ip(3, "C:\\a\\x"), ip(2, "C:\\a-old"), ip(1, "C:\\a")]);
        let mut ids: Vec<u32> = top.iter().map(|x| x.id).collect();
        ids.sort();
        assert_eq!(ids, [1, 2]);
        // Case and a trailing backslash don't matter; a name that only starts the same isn't inside.
        let top = outermost(vec![ip(1, "C:\\A\\"), ip(2, "c:\\a\\B\\c"), ip(3, "c:\\a"), ip(4, "c:\\ab")]);
        let mut ids: Vec<u32> = top.iter().map(|x| x.id).collect();
        ids.sort();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&4));
        assert!(!ids.contains(&2));
    }
}
