//! Duplicate files under the focused folder (see `vt_core::dupes`).
//!
//! The candidate list is read under the tree lock, then the lock is released while files are
//! read, which can take minutes. Results are checked against the tree again before they go
//! back. The log gets counts, byte totals, timings and OS error codes, never a name or path.

use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::State;
use vt_core::dupes::{self, Group};

use crate::{applog, check, err, with_tree, Busy, Res, Shared};

#[derive(Default)]
pub struct DupeState {
    pub running: AtomicBool,
    cur: Mutex<Option<Arc<dupes::Progress>>>,
}

const STALE: &str = "The scan changed. Find duplicates again.";

#[derive(Serialize, Clone)]
pub struct ProgressDto {
    /// "check" (both ends of each file) or "compare" (whole files).
    phase: &'static str,
    files: u64,
    files_total: u64,
    bytes: u64,
    bytes_total: u64,
}

#[derive(Serialize)]
pub struct MemberDto {
    id: u32,
    name: String,
    /// Full path, exactly as the tree builds it: staging and the Recycle Bin check it.
    path: String,
    /// Below the folder searched.
    rel: String,
    alloc: u64,
    mtime: i64,
    /// Has other hard-link names, so deleting it frees nothing.
    linked: bool,
    dir: bool,
}

#[derive(Serialize)]
pub struct GroupDto {
    size: u64,
    reclaim: u64,
    members: Vec<MemberDto>,
}

#[derive(Serialize)]
pub struct FolderGroupDto {
    size: u64,
    files: u32,
    reclaim: u64,
    members: Vec<MemberDto>,
}

#[derive(Serialize)]
pub struct DupesDto {
    focus: u32,
    groups: Vec<GroupDto>,
    folder_groups: Vec<FolderGroupDto>,
    /// Groups left out to stay within the limit, and what they would free.
    more: usize,
    more_reclaim: u64,
    /// Over every group.
    reclaim: u64,
    /// Files at or above the size floor.
    considered: u64,
    /// Files read because another file had the same size.
    checked: usize,
    /// Online-only files, never read.
    cloud: u64,
    /// Files that couldn't be read or changed since the scan.
    skipped: u64,
    ms: u64,
}

/// Finds duplicate files under folder `focus`, at least `min_bytes` each.
#[tauri::command]
pub async fn dupes_find(state: State<'_, Shared>, focus: u32, min_bytes: u64, on_progress: Channel<ProgressDto>) -> Res<DupesDto> {
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.dupes.running).ok_or("Already looking for duplicates.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        let progress = Arc::new(dupes::Progress::default());
        *shared.dupes.cur.lock().map_err(err)? = Some(progress.clone());
        let r = run(&shared, focus, min_bytes, &progress, on_progress);
        *shared.dupes.cur.lock().map_err(err)? = None;
        r
    })
    .await
    .map_err(err)?
}

fn run(shared: &Shared, focus: u32, min: u64, progress: &Arc<dupes::Progress>, ch: Channel<ProgressDto>) -> Res<DupesDto> {
    let started = std::time::Instant::now();
    let (gen, base, c, folder_cands) = with_tree(shared, |t| {
        let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
        check(t, focus)?;
        if !t.is_dir(focus) || t.is_gone(focus) {
            return Err("Pick a folder.".to_string());
        }
        Ok((gen, t.path(focus), dupes::candidates(t, focus, min.max(1)), dupes::folder_candidates(t, focus, min.max(1))))
    })??;

    let done = Arc::new(AtomicBool::new(false));
    let ticker = {
        let (p, d) = (progress.clone(), done.clone());
        std::thread::spawn(move || {
            while !d.load(Relaxed) {
                let _ = ch.send(ProgressDto {
                    phase: if p.phase.load(Relaxed) >= 2 { "compare" } else { "check" },
                    files: p.files.load(Relaxed),
                    files_total: p.files_total.load(Relaxed),
                    bytes: p.bytes.load(Relaxed),
                    bytes_total: p.bytes_total.load(Relaxed),
                });
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        })
    };
    // Files, then folders; both read without the tree lock.
    let found = {
        let _stop = SetOnDrop(done);
        dupes::find(&c.list, &dupes::Disk, progress, dupes::THREADS).and_then(|f| Ok((f, dupes::verify_folders(folder_cands, &dupes::Disk, progress)?)))
    };
    let _ = ticker.join();
    let secs = started.elapsed().as_secs_f64();
    let Ok((found, folder_groups)) = found else {
        applog::info(format!("duplicates: cancelled after {secs:.1} s ({} candidates)", c.list.len()));
        return Err("Cancelled.".into());
    };

    let s = &found.stats;
    let skipped = s.failed + s.changed;
    let codes = s.common_error.map(|(code, n)| format!(", most often os error {code} ({n})")).unwrap_or_default();
    let (summary, folder_groups) = with_tree(shared, |t| {
        if shared.gen.load(std::sync::atomic::Ordering::Acquire) != gen {
            return Err(STALE.to_string());
        }
        // Something may have gone to the Recycle Bin meanwhile; the ids are still this tree's.
        let live = |id: u32| (id as usize) < t.len() && !t.is_gone(id);
        let sum = dupes::summarize(found.groups, live, dupes::MAX_GROUPS);
        let mut fgs = folder_groups;
        // A folder that lost files meanwhile no longer matches what was read.
        for g in &mut fgs {
            let (files, size) = (g.files, g.size);
            g.members.retain(|m| live(m.id) && t.files(m.id) == files && t.size(m.id) == size);
        }
        fgs.retain(|g| g.members.len() > 1);
        Ok((sum, fgs))
    })?
    .inspect_err(|_| applog::info(format!("duplicates: the scan changed during the search, {secs:.1} s")))?;
    applog::info(format!(
        "duplicates: {} files over the floor, {} checked, {} groups, {:.2} GB reclaimable, {:.2} GB read, {} online-only, {} skipped{codes}, {} link names, {secs:.1} s",
        c.considered,
        c.list.len(),
        summary.groups.len() + summary.more,
        summary.reclaim as f64 / 1e9,
        s.bytes_read as f64 / 1e9,
        c.cloud + s.cloud,
        skipped,
        s.link_names,
    ));
    let rel = |p: &str| p.get(base.len()..).unwrap_or_default().trim_start_matches('\\').to_string();
    let name = |p: &str| p.rsplit('\\').next().unwrap_or(p).to_string();
    let group_dto = |g: Group| GroupDto {
        size: g.size,
        reclaim: g.reclaim(),
        members: g
            .members
            .into_iter()
            .map(|m| MemberDto { id: m.id, name: name(&m.path), rel: rel(&m.path), path: m.path, alloc: m.alloc, mtime: m.mtime, linked: m.linked, dir: false })
            .collect(),
    };
    let folder_dto = |g: dupes::FolderGroup| FolderGroupDto {
        size: g.size,
        files: g.files,
        reclaim: g.reclaim(),
        members: g
            .members
            .into_iter()
            .map(|m| MemberDto { id: m.id, name: name(&m.path), rel: rel(&m.path), path: m.path, alloc: m.alloc, mtime: m.mtime, linked: false, dir: true })
            .collect(),
    };
    Ok(DupesDto {
        focus,
        more: summary.more,
        more_reclaim: summary.more_reclaim,
        reclaim: summary.reclaim,
        groups: summary.groups.into_iter().map(group_dto).collect(),
        folder_groups: folder_groups.into_iter().map(folder_dto).collect(),
        considered: c.considered,
        checked: c.list.len(),
        cloud: c.cloud + s.cloud,
        skipped,
        ms: started.elapsed().as_millis() as u64,
    })
}

/// Sets the flag when dropped, so the progress ticker stops even if the search panics.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

#[tauri::command]
pub fn dupes_cancel(state: State<'_, Shared>) {
    if let Ok(g) = state.dupes.cur.lock() {
        if let Some(p) = g.as_ref() {
            p.cancel.store(true, Relaxed);
        }
    }
}

/// Replaces `targets` with same-volume NTFS hard links to `canonical`, updating the live tree.
/// Afterwards the paths are names of one file, not copies: an edit through any name shows
/// under all of them. The report's `note` says so for the UI.
#[tauri::command]
pub async fn dupes_hardlink(state: State<'_, Shared>, canonical: crate::IdPath, targets: Vec<crate::IdPath>) -> Res<dupes::HardlinkReport> {
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.dupes.running).ok_or("Already working on duplicates.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        crate::live(&shared)?;
        let (gen, valid_targets): (u64, Vec<(u32, String)>) = with_tree(&shared, |t| {
            let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
            if canonical.id == 0 || (canonical.id as usize) >= t.len() || t.is_gone(canonical.id) || !t.path(canonical.id).eq_ignore_ascii_case(&canonical.path) {
                return Err("The scan changed since you chose these files.".to_string());
            }
            let valid: Vec<(u32, String)> = targets
                .into_iter()
                .filter(|x| x.id != 0 && x.id != canonical.id && (x.id as usize) < t.len() && !t.is_gone(x.id) && t.path(x.id).eq_ignore_ascii_case(&x.path))
                .map(|x| (x.id, x.path))
                .collect();
            Ok((gen, valid))
        })??;
        // The kept file too: a program's or Windows' own file must not start changing with a copy.
        if let Some(why) = vt_core::protect::refusal(&canonical.path) {
            return Err(format!("{}: {why}.", canonical.path));
        }
        let (valid_targets, kept): (Vec<_>, Vec<_>) = valid_targets.into_iter().partition(|(_, p)| vt_core::protect::refusal(p).is_none());
        let onedrive = vt_core::cleanup::onedrive_roots();
        let mut rep = dupes::hardlink_replace(&canonical.path, &valid_targets, &onedrive).map_err(err)?;
        rep.skipped.extend(kept.into_iter().filter_map(|(_, p)| vt_core::protect::refusal(&p).map(|why| (p, why.to_string()))));
        if !rep.linked.is_empty() {
            if let Ok(mut g) = shared.tree.write() {
                if let Some(t) = g.as_mut().filter(|_| shared.gen.load(std::sync::atomic::Ordering::Acquire) == gen) {
                    for (id, _) in &rep.linked {
                        t.mark_link_alias(canonical.id, *id);
                    }
                }
            }
        }
        applog::info(format!(
            "duplicates hardlink: {} linked, {} skipped, {:.2} GB freed",
            rep.linked.len(),
            rep.skipped.len(),
            rep.freed as f64 / 1e9
        ));
        Ok(rep)
    })
    .await
    .map_err(err)?
}
