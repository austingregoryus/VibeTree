//! Tidying up after programs: leftover folders and broken registry entries.
//!
//! Leftovers go to the Recycle Bin from this unelevated process, and only folders directly
//! inside your own app-data folders that the last scan listed. ProgramData leftovers are
//! shown but left to you.
//!
//! Registry fixes first save a `.reg` backup of the exact entry in
//! `<LocalAppData>\VibeTree\regbackup`, written here, unelevated, and refuse the delete if
//! that fails. Your own entries (HKCU) are then deleted here. Machine-wide ones (HKLM) go to
//! the elevated helper (`--vt-reg`), handed entry ids only: it reads each entry again,
//! checks its program is still missing, and deletes it. It writes nothing outside its own
//! output folder, so never into your folders.
//!
//! Neither runs when the UI itself is elevated: both would write into your folders (the
//! Recycle Bin move, the backup) with administrator rights.
//!
//! The log gets counts, timings and error codes only: no folder, app, or entry names.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::State;
use vt_core::leftovers::{self, Leftover};
use vt_core::regcheck::{self, Base, Entry, Status};
use vt_core::{apps, perf, win};

use crate::{applog, elevate, err, helper, Busy, Shared};

#[derive(Default)]
pub struct TidyState {
    /// The last leftovers list. Only folders on it can be removed.
    leftovers: Mutex<Vec<Leftover>>,
    pub busy: AtomicBool,
}

const ELEVATED_LEFTOVERS: &str = "VibeTree is running as administrator. Start it normally to remove leftovers from your own folders.";
const ELEVATED_REG: &str = "VibeTree is running as administrator. Start it normally to fix registry entries: their backups go in your own folders.";

// ---------- leftovers ----------

#[derive(Serialize)]
pub struct LeftoversDto {
    items: Vec<Leftover>,
    /// Removal is refused while true.
    elevated: bool,
}

#[tauri::command]
pub async fn leftovers_scan(state: State<'_, Shared>) -> Result<LeftoversDto, String> {
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.tidy.busy).ok_or("VibeTree is already tidying up.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        let t0 = Instant::now();
        let now = win::now_unix();
        let installed = apps::list(None, now).0;
        let running = running_programs();
        let startup = startup_programs();
        let items = {
            let g = shared.tree.read().map_err(err)?;
            let cx = leftovers::Context { tree: g.as_ref(), apps: &installed, running: &running, startup: &startup, now };
            leftovers::scan(&leftovers::roots(), &cx)
        };
        applog::info(format!(
            "leftovers: {} found ({} in your folders), {:.2} GB, {:.1} s",
            items.len(),
            items.iter().filter(|l| l.removable).count(),
            items.iter().map(|l| l.bytes).sum::<u64>() as f64 / 1e9,
            t0.elapsed().as_secs_f64()
        ));
        *shared.tidy.leftovers.lock().map_err(err)? = items.clone();
        Ok(LeftoversDto { items, elevated: win::is_elevated() })
    })
    .await
    .map_err(err)?
}

/// Full paths of the programs running now.
fn running_programs() -> Vec<String> {
    let mut s = perf::Sampler::new();
    let _ = s.tick();
    std::thread::sleep(Duration::from_millis(30));
    s.tick().map(|x| x.apps.into_iter().filter_map(|a| a.path.map(|p| p.to_string())).collect()).unwrap_or_default()
}

/// The programs startup entries run.
fn startup_programs() -> Vec<String> {
    perf::startup_items()
        .into_iter()
        .filter_map(|i| regcheck::expand_vars(&i.command, &|v| vt_core::cleanup::expand(&format!("%{v}%"))))
        .map(|c| apps::program_of(&c))
        .collect()
}

#[derive(Serialize, Clone)]
pub struct Refused {
    path: String,
    why: String,
}

#[derive(Serialize)]
pub struct RemoveDto {
    removed: Vec<String>,
    freed: u64,
    failed: Vec<Refused>,
    /// Set when Windows' move was cancelled or failed partway. The other fields still say
    /// what happened on disk.
    error: Option<String>,
}

/// Moves chosen leftovers to the Recycle Bin. Each must be on the last list, still directly
/// inside your own app-data folders, still a real folder (not a link), and still there.
#[tauri::command]
pub async fn leftovers_remove(state: State<'_, Shared>, paths: Vec<String>) -> Result<RemoveDto, String> {
    if win::is_elevated() {
        return Ok(RemoveDto { removed: vec![], freed: 0, failed: paths.into_iter().map(|path| Refused { path, why: ELEVATED_LEFTOVERS.into() }).collect(), error: None });
    }
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.tidy.busy).ok_or("VibeTree is already tidying up.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        let t0 = Instant::now();
        let known = shared.tidy.leftovers.lock().map_err(err)?.clone();
        let roots = leftovers::user_roots();
        let mut out = RemoveDto { removed: vec![], freed: 0, failed: vec![], error: None };
        let mut ok: Vec<(String, u64)> = Vec::new();
        for p in paths {
            let Some(item) = known.iter().find(|l| l.path.eq_ignore_ascii_case(&p)) else {
                out.failed.push(Refused { path: p, why: "It isn't on the leftovers list anymore. Look again first.".into() });
                continue;
            };
            if !item.removable {
                out.failed.push(Refused { path: p, why: "It's in ProgramData, which needs an administrator. Delete it yourself in Explorer if you're sure.".into() });
                continue;
            }
            match leftovers::check_removable(&p, &roots) {
                Ok(clean) if !ok.iter().any(|(q, _)| q.eq_ignore_ascii_case(&clean)) => ok.push((clean, item.bytes)),
                Ok(_) => {}
                Err(e) => out.failed.push(Refused { path: p, why: format!("{e:#}") }),
            }
        }
        let list: Vec<String> = ok.iter().map(|(p, _)| p.clone()).collect();
        if let Err(e) = crate::shell::recycle(&list) {
            out.error = Some(e.to_string());
        }
        // Checked before taking the lock, which the window's own commands wait on.
        let gone: Vec<bool> = ok.iter().map(|(p, _)| crate::is_gone_on_disk(p)).collect();
        {
            let mut g = shared.tree.write().map_err(err)?;
            let mut t = g.as_mut();
            for ((p, bytes), gone) in ok.into_iter().zip(gone) {
                if !gone {
                    out.failed.push(Refused { path: p, why: "Windows couldn't move it to the Recycle Bin. Something may be using it.".into() });
                    continue;
                }
                let mut freed = bytes;
                if let Some(t) = t.as_deref_mut() {
                    if let Some(i) = t.find_path(&p).filter(|&i| i != 0 && !t.is_gone(i)) {
                        freed = t.alloc(i).saturating_sub(t.shared_alloc(i));
                        t.remove(i);
                    }
                }
                out.freed += freed;
                out.removed.push(p);
            }
        }
        if let Ok(mut l) = shared.tidy.leftovers.lock() {
            l.retain(|x| !out.removed.iter().any(|r| r.eq_ignore_ascii_case(&x.path)));
        }
        applog::info(format!(
            "leftovers removal: {} to the Recycle Bin, {} refused or failed, {:.2} GB, {:.1} s{}",
            out.removed.len(),
            out.failed.len(),
            out.freed as f64 / 1e9,
            t0.elapsed().as_secs_f64(),
            if out.error.is_some() { ", Windows reported a problem" } else { "" }
        ));
        Ok(out)
    })
    .await
    .map_err(err)?
}

// ---------- registry ----------

/// `<LocalAppData>\VibeTree\regbackup`, from Windows' known folder. Not created here: only
/// an unelevated fix creates it.
fn backup_dir() -> PathBuf {
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    win::known_folder(&FOLDERID_LocalAppData).map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("VibeTree").join("regbackup")
}

#[derive(Serialize)]
pub struct RegScanDto {
    entries: Vec<Entry>,
    checked: u32,
    assoc_capped: bool,
    elevated: bool,
    backup_dir: String,
}

#[tauri::command]
pub async fn regcheck_scan() -> Result<RegScanDto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let r = regcheck::scan(&Base::system(), &regcheck::System::new(), regcheck::ASSOC_CAP);
        let broken = r.entries.iter().filter(|e| e.status == Status::Broken).count();
        applog::info(format!(
            "registry check: {} entries read, {broken} broken, {} can't be checked, {:.1} s{}",
            r.checked,
            r.entries.len() - broken,
            t0.elapsed().as_secs_f64(),
            if r.assoc_capped { " (file types capped)" } else { "" }
        ));
        RegScanDto { entries: r.entries, checked: r.checked, assoc_capped: r.assoc_capped, elevated: win::is_elevated(), backup_dir: backup_dir().display().to_string() }
    })
    .await
    .map_err(err)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct FixResult {
    pub id: String,
    /// done, failed, skipped
    pub state: String,
    pub detail: String,
    /// The backup file, when one was written.
    pub backup: String,
}

fn result(id: &str, state: &str, detail: impl Into<String>, backup: &str) -> FixResult {
    FixResult { id: id.into(), state: state.into(), detail: detail.into(), backup: backup.into() }
}

/// Backs up and removes the chosen broken entries. Every id gets exactly one result.
#[tauri::command]
pub async fn regcheck_fix(state: State<'_, Shared>, ids: Vec<String>) -> Result<Vec<FixResult>, String> {
    if win::is_elevated() {
        return Ok(ids.iter().map(|id| result(id, "skipped", ELEVATED_REG, "")).collect());
    }
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.tidy.busy).ok_or("VibeTree is already tidying up.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        let base = Base::system();
        let probe = regcheck::System::new();
        let dir = backup_dir();
        let now = win::now_unix();
        let mut seen = std::collections::HashSet::new();
        let unique_ids: Vec<String> = ids.into_iter().filter(|id| seen.insert(id.clone())).collect();
        let mut out: Vec<FixResult> = Vec::new();
        let mut machine: Vec<(String, String)> = Vec::new(); // id, backup
        for id in &unique_ids {
            // Decide "skipped" (nothing to do) apart from "failed" (couldn't do it).
            match regcheck::check_one(&base, id, &probe) {
                Ok(Some(e)) if e.status == Status::Broken && e.fixable => {}
                Ok(Some(e)) if !e.fixable => {
                    out.push(result(id, "skipped", "This kind of entry is fixed in Windows Settings", ""));
                    continue;
                }
                Ok(_) => {
                    out.push(result(id, "skipped", "It isn't broken anymore, or can't be checked right now, so it was left alone", ""));
                    continue;
                }
                Err(e) => {
                    out.push(result(id, "skipped", format!("{e:#}"), ""));
                    continue;
                }
            }
            if regcheck::is_machine(&base, id) {
                match regcheck::prepare(&base, id, &probe, &dir, now) {
                    Ok((_, b)) => machine.push((id.clone(), b.display().to_string())),
                    Err(e) => out.push(result(id, "failed", format!("Not removed. {e:#}"), "")),
                }
            } else {
                out.push(match regcheck::prepare(&base, id, &probe, &dir, now) {
                    Err(e) => result(id, "failed", format!("Not removed. {e:#}"), ""),
                    Ok((_, b)) => match regcheck::delete(&base, id) {
                        Ok(()) => result(id, "done", "", &b.display().to_string()),
                        // Part of a key may be gone already: the backup stays, and says where.
                        Err(e) => result(id, "failed", format!("Removing it may have stopped partway; its backup is kept. {e:#}"), &b.display().to_string()),
                    },
                });
            }
        }
        if !machine.is_empty() {
            out.extend(run_elevated(&machine));
        }
        // In the order asked for.
        out.sort_by_key(|r| unique_ids.iter().position(|i| *i == r.id).unwrap_or(usize::MAX));
        let count = |s: &str| out.iter().filter(|r| r.state == s).count();
        applog::info(format!("registry fix: {} chosen, {} removed, {} failed, {} skipped", out.len(), count("done"), count("failed"), count("skipped")));
        // By position, with only the error codes from the detail: entry names stay out.
        for (k, r) in out.iter().enumerate().filter(|(_, r)| r.state == "failed") {
            applog::warn(format!("registry fix item {} of {} failed{}", k + 1, out.len(), codes_of(&r.detail)));
        }
        Ok(out)
    })
    .await
    .map_err(err)?
}

/// Hands machine-wide ids to the elevated helper. Backups were already written. A backup
/// whose entry certainly stayed (the helper never ran, or said it left it) is removed again.
fn run_elevated(jobs: &[(String, String)]) -> Vec<FixResult> {
    let ids: Vec<String> = jobs.iter().map(|(i, _)| i.clone()).collect();
    let backup_of = |id: &str| jobs.iter().find(|(i, _)| i == id).map(|(_, b)| b.clone()).unwrap_or_default();
    let drop_backups = |list: &[FixResult]| {
        // Only entries the helper certainly left alone: a failed delete may have removed part of a key.
        for r in list.iter().filter(|r| r.state == "skipped") {
            let b = backup_of(&r.id);
            if !b.is_empty() {
                let _ = std::fs::remove_file(b);
            }
        }
    };
    let not_run = |why: String| {
        let list: Vec<FixResult> = ids.iter().map(|id| result(id, "skipped", format!("Nothing was removed: {why}"), "")).collect();
        drop_backups(&list);
        list
    };
    let mut job = match elevate::Job::new("reg") {
        Ok(j) => j,
        Err(e) => return not_run(format!("{e:#}")),
    };
    let status = job.out.join("status.json");
    let read = || std::fs::read(&status).ok().and_then(|b| serde_json::from_slice::<Vec<FixResult>>(&b).ok()).unwrap_or_default();
    let proc = match job.start_with_ids("--vt-reg", &ids) {
        Ok(p) => p,
        Err(e) => return not_run(e.to_string()),
    };
    let deadline = Instant::now() + Duration::from_secs(10 * 60);
    let mut timed_out = false;
    while proc.poll(300).is_none() {
        if Instant::now() > deadline {
            timed_out = true;
            break;
        }
    }
    let got = read();
    let unfinished = if timed_out { "The administrator helper didn't finish in time".to_string() } else { format!("The administrator helper stopped before finishing{}", proc.note_suffix()) };
    let list: Vec<FixResult> = ids
        .iter()
        .map(|id| match got.iter().find(|r| &r.id == id).filter(|r| r.state != "queued" && r.state != "running") {
            Some(r) => FixResult { backup: if r.state == "skipped" { String::new() } else { backup_of(id) }, ..r.clone() },
            // It may or may not have been removed: keep its backup and say where it is.
            None => FixResult { id: id.clone(), state: "unknown".into(), detail: unfinished.clone(), backup: backup_of(id) },
        })
        .collect();
    drop_backups(&list);
    list.into_iter().map(|r| if r.state == "unknown" { FixResult { state: "failed".into(), ..r } } else { r }).collect()
}

/// `--vt-reg <jobs.json> <sha256> <outdir>`: elevated. Reads registry entry ids, and for each
/// machine-wide one reads the entry again, checks its program is still missing, and deletes
/// it. Writes only `<outdir>\status.json`; the backups were written before elevation.
pub fn helper_main(args: &[String]) -> i32 {
    let Some((bytes, out, _pin)) = helper::open_job(args) else { return 2 };
    let Ok(ids) = serde_json::from_slice::<Vec<String>>(&bytes) else { return 2 };
    let status_file = out.join("status.json");
    let mut status: Vec<FixResult> = ids.iter().map(|id| result(id, "queued", "", "")).collect();
    let write = |s: &[FixResult]| helper::write_atomic(&status_file, &serde_json::to_vec(s).unwrap_or_default());
    write(&status);
    let base = Base::system();
    let probe = regcheck::System::new();
    for k in 0..status.len() {
        let id = status[k].id.clone();
        status[k].state = "running".into();
        write(&status);
        status[k] = if !regcheck::is_machine(&base, &id) {
            result(&id, "skipped", "Not a machine-wide entry", "")
        } else {
            match regcheck::recheck(&base, &id, &probe) {
                Err(e) => result(&id, "skipped", format!("{e:#}"), ""),
                Ok(()) => match regcheck::delete(&base, &id) {
                    Ok(()) => result(&id, "done", "", ""),
                    Err(e) => result(&id, "failed", format!("Removing it may have stopped partway; its backup is kept. {e:#}"), ""),
                },
            }
        };
        write(&status);
    }
    0
}

/// The `(code N)` and `(error N)` parts of a detail, as ` (error 5)`, or nothing.
fn codes_of(detail: &str) -> String {
    let mut out = String::new();
    for word in ["code ", "error "] {
        let mut rest = detail;
        while let Some(i) = rest.find(word) {
            rest = &rest[i + word.len()..];
            let n: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
            if !n.is_empty() {
                out.push_str(&format!(" ({word}{n})"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_details_keep_only_codes() {
        assert_eq!(codes_of("It isn't broken anymore, so it was left alone"), "");
        assert_eq!(codes_of("Not removed: the backup couldn't be saved. reg.exe couldn't export the key (code 1)"), " (code 1)");
        assert_eq!(codes_of("Couldn't remove it (error 5)"), " (error 5)");
    }
}
