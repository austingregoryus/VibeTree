//! "What grew": every finished scan is kept as a small history entry, and the current tree
//! can be compared with an earlier entry of the same folder.
//!
//! The history lives in `<LocalAppData>\VibeTree\history`. A UI started with "Run as
//! administrator" neither reads nor writes it, as with every other user folder.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;
use tauri::State;
use vt_core::history::{self, Diff, Row};
use vt_core::{win, Tree};

use crate::{applog, check, elevate, err, with_tree, Res, Shared};

#[derive(Default)]
pub struct GrewState {
    /// The comparison for the current tree: the tree's generation, the entry, the result.
    cur: Mutex<Option<(u64, String, Diff)>>,
}

const OFF: &str = "VibeTree is running as administrator, so it doesn't keep a scan history. Start it normally to see what grew.";
const STALE: &str = "The scan changed. Pick an earlier scan again.";

fn dir() -> Res<PathBuf> {
    if win::is_elevated() {
        return Err(OFF.into());
    }
    Ok(elevate::data_dir("history"))
}

/// Keeps a finished scan as a history entry. The tree is pruned here, before it becomes
/// the current tree, and written on another thread so the scan's reply doesn't wait on disk.
pub fn remember(t: &Tree) {
    if win::is_elevated() || t.meta.root_path.is_empty() {
        return;
    }
    let started = std::time::Instant::now();
    let pruned = history::prune(t);
    std::thread::spawn(move || match history::save(&elevate::data_dir("history"), &pruned) {
        Ok(()) => applog::info(format!("history saved: {} entries, {} ms", pruned.len(), started.elapsed().as_millis())),
        // Only the error code: the message would name the file.
        Err(e) => match e.downcast_ref::<std::io::Error>().and_then(|x| x.raw_os_error()) {
            Some(code) => applog::warn(format!("history not saved (os error {code})")),
            None => applog::warn("history not saved"),
        },
    });
}

/// The newest scan in the history, if there is one and it can be read.
pub fn last() -> Option<Tree> {
    let dir = dir().ok()?;
    history::load(&dir, &history::latest(&dir)?).map_err(|_| applog::warn("the last scan couldn't be reopened")).ok()
}

#[derive(Serialize)]
pub struct BaseDto {
    id: String,
    started: i64,
    mode: String,
    denied: u64,
}

#[derive(Serialize)]
pub struct HistoryDto {
    /// Earlier scans of the current tree's folder, newest first.
    entries: Vec<BaseDto>,
    /// Bytes the whole history holds.
    bytes: u64,
}

#[tauri::command]
pub async fn history_list(state: State<'_, Shared>) -> Res<HistoryDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = dir()?;
        let (root, now) = with_tree(&shared, |t| (t.meta.root_path.clone(), t.meta.started))?;
        let entries = history::list(&dir, &root)
            .into_iter()
            .filter(|e| e.meta.started < now)
            .map(|e| BaseDto { id: e.id, started: e.meta.started, mode: e.meta.mode, denied: e.meta.denied })
            .collect();
        Ok(HistoryDto { entries, bytes: history::size(&dir) })
    })
    .await
    .map_err(err)?
}

#[derive(Serialize)]
pub struct CompareDto {
    base: BaseDto,
    old: u64,
    new: u64,
}

/// Compares the current tree with history entry `id`.
#[tauri::command]
pub async fn grew_select(state: State<'_, Shared>, id: String) -> Res<CompareDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = dir()?;
        // Loaded before the tree lock is taken; only the comparison runs under it.
        let old = history::load(&dir, &id).map_err(|_| "That earlier scan can't be read any more.".to_string())?;
        let (gen, d, new) = with_tree(&shared, |t| {
            let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
            history::same_root(&old.meta.root_path, &t.meta.root_path).then(|| (gen, history::diff(&old, t), t.alloc(0)))
        })?
        .ok_or("That earlier scan is of a different folder.")?;
        if shared.gen.load(std::sync::atomic::Ordering::Acquire) != gen {
            return Err(STALE.into());
        }
        let m = &d.base;
        let dto = CompareDto { base: BaseDto { id: id.clone(), started: m.started, mode: m.mode.clone(), denied: m.denied }, old: old.alloc(0), new };
        *shared.grew.cur.lock().map_err(err)? = Some((gen, id, d));
        Ok(dto)
    })
    .await
    .map_err(err)?
}

/// Runs `f` with the current comparison and tree, if the comparison is for this tree.
fn with_diff<T>(s: &Shared, f: impl FnOnce(&Diff, &Tree) -> Res<T>) -> Res<T> {
    let g = s.grew.cur.lock().map_err(err)?;
    let (gen, _, d) = g.as_ref().ok_or("No earlier scan picked.")?;
    with_tree(s, |t| {
        if *gen != s.gen.load(std::sync::atomic::Ordering::Acquire) {
            return Err(STALE.into());
        }
        f(d, t)
    })?
}

#[derive(Serialize)]
pub struct RowDto {
    /// The item in the current tree; `None` for one that is gone.
    id: Option<u32>,
    name: String,
    dir: bool,
    old: Option<u64>,
    new: Option<u64>,
    delta: i64,
}

fn row_dto(r: Row) -> RowDto {
    let delta = r.delta();
    RowDto { id: r.id, name: r.name, dir: r.dir, old: r.old, new: r.new, delta }
}

#[derive(Serialize)]
pub struct RowsDto {
    old: Option<u64>,
    new: u64,
    delta: i64,
    /// Changed entries, largest growth first.
    rows: Vec<RowDto>,
    /// Changed entries left out to stay within the limit, the smallest changes.
    more: usize,
    /// Entries that didn't change.
    same: usize,
    /// Small entries without their own row, summed.
    other: Option<RowDto>,
}

/// What changed directly inside folder `id`.
#[tauri::command]
pub async fn grew_rows(state: State<'_, Shared>, id: u32, limit: usize) -> Res<RowsDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_diff(&shared, |d, t| {
            check(t, id)?;
            if !t.is_dir(id) {
                return Err("Pick a folder.".into());
            }
            let (rows, other) = d.rows(t, id);
            let (mut changed, same): (Vec<Row>, Vec<Row>) = rows.into_iter().partition(|r| r.delta() != 0);
            let more = changed.len().saturating_sub(limit);
            if more > 0 {
                changed.sort_by_key(|r| std::cmp::Reverse(r.delta().unsigned_abs()));
                changed.truncate(limit);
                changed.sort_by(|a, b| b.delta().cmp(&a.delta()).then_with(|| a.name.cmp(&b.name)));
            }
            Ok(RowsDto {
                old: d.old_of(id),
                new: t.alloc(id),
                delta: d.delta(t, id),
                rows: changed.into_iter().map(row_dto).collect(),
                more,
                same: same.len(),
                other: (other.delta() != 0).then(|| row_dto(other)),
            })
        })
    })
    .await
    .map_err(err)?
}

#[derive(Serialize)]
pub struct SpotDto {
    id: u32,
    /// Below the folder asked about; empty for that folder itself.
    path: String,
    here: i64,
    total: i64,
}

/// Up to `n` folders under `id` where the growth is concentrated.
#[tauri::command]
pub async fn grew_hotspots(state: State<'_, Shared>, id: u32, n: usize) -> Res<Vec<SpotDto>> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_diff(&shared, |d, t| {
            check(t, id)?;
            let base = t.path(id);
            let rel = |p: String| p.get(base.len()..).unwrap_or_default().trim_start_matches('\\').to_string();
            Ok(d.hotspots(t, id, n.min(50)).into_iter().map(|s| SpotDto { id: s.id, path: rel(t.path(s.id)), here: s.here, total: s.total }).collect())
        })
    })
    .await
    .map_err(err)?
}

/// Deletes the whole scan history.
#[tauri::command]
pub async fn history_clear(state: State<'_, Shared>) -> Res<()> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = dir()?;
        *shared.grew.cur.lock().map_err(err)? = None;
        let r = history::clear(&dir);
        match &r {
            Ok(()) => applog::info("history cleared"),
            Err(e) => applog::warn(format!("history not fully cleared (os error {})", e.raw_os_error().unwrap_or(0))),
        }
        r.map_err(|_| "Some of the history couldn't be deleted.".to_string())
    })
    .await
    .map_err(err)?
}
