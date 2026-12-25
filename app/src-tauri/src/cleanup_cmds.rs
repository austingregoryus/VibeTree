//! Cleanup commands.
//!
//! User-level rules and project build folders are removed in this unelevated process.
//! Rules that need administrator rights (Windows temp, update downloads, old drivers,
//! component store) go to one elevated helper, which is handed rule ids only and resolves
//! every location itself.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;
use vt_core::cleanup::{self, Action, Artifact, Item, Pack, PACKS};
use vt_core::model::{F_COMPRESSED, F_GONE, F_LINK_ALIAS, F_WOF};
use vt_core::{plan, walk, win, Tree};

use crate::{elevate, err, helper, Busy, IdPath, Shared};

#[derive(Serialize)]
pub struct ScanDto {
    packs: Vec<Pack>,
    items: Vec<Item>,
    /// Admin rules can run without a prompt.
    elevated: bool,
}

#[tauri::command]
pub async fn cleanup_scan(state: State<'_, Shared>) -> Result<ScanDto, String> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let items = crate::with_live_tree(&shared, |t| cleanup::scan_without_drivers(t, win::now_unix()))?;
        *shared.rules.lock().map_err(err)? = Some(items.clone());
        Ok(ScanDto { packs: PACKS.to_vec(), items, elevated: win::is_elevated() })
    })
    .await
    .map_err(err)?
}

/// The old drivers, which [`cleanup_scan`] leaves out because Windows takes seconds to list them.
#[tauri::command]
pub async fn cleanup_drivers(state: State<'_, Shared>) -> Result<Option<Item>, String> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let item = cleanup::drivers_item(win::now_unix());
        if let Some(rules) = shared.rules.lock().map_err(err)?.as_mut() {
            rules.retain(|i| i.id != "drivers");
            rules.extend(item.clone());
        }
        Ok(item)
    })
    .await
    .map_err(err)?
}

#[derive(Serialize)]
pub struct PlanDto {
    /// `C:`: the scanned drive, or the Windows one without a scan.
    drive: String,
    total: u64,
    /// Free now, not when it was scanned.
    free: u64,
    /// The lists that come from a scan are in it.
    scanned: bool,
    steps: Vec<plan::Step>,
}

/// Everything that could give space back on one drive, least regret first. Uses the sizes of
/// the last [`cleanup_scan`]; `None` until there was one, because measuring here would hold the
/// tree while it works.
#[tauri::command]
pub async fn cleanup_plan(state: State<'_, Shared>) -> Result<Option<PlanDto>, String> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let installed = shared.apps.cached_names();
        let now = win::now_unix();
        let Some(items) = shared.rules.lock().map_err(err)?.clone() else { return Ok(None) };
        let g = shared.tree.read().map_err(err)?;
        let tree = crate::live_tree(&g, &shared).filter(|t| t.meta.root_path.as_bytes().get(1) == Some(&b':'));
        let drive = tree.map_or_else(win::windows_dir, |t| t.meta.root_path.clone()).get(..2).unwrap_or("C:").to_uppercase();
        let steps = plan::gather(&drive, tree, &items, &installed, now);
        let (total, free) = win::disk_space(&format!("{drive}\\")).unwrap_or((0, 0));
        Ok(Some(PlanDto { drive, total, free, scanned: tree.is_some(), steps }))
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub async fn project_artifacts(state: State<'_, Shared>) -> Result<Vec<Artifact>, String> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let g = shared.tree.read().map_err(err)?;
        Ok(crate::live_tree(&g, &shared).map(cleanup::project_artifacts).unwrap_or_default())
    })
    .await
    .map_err(err)?
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RunResult {
    /// Rule id, or `art:<node id>` for a project build folder.
    pub id: String,
    /// running, done, failed, opened, skipped
    pub state: String,
    pub freed: u64,
    pub deleted: u64,
    pub skipped: u64,
    pub detail: String,
}

/// Runs the chosen rules and build folders. Results stream through `on_item` as each one
/// finishes; the return value has them all. Every id gets exactly one final result.
#[tauri::command]
pub async fn cleanup_run(state: State<'_, Shared>, ids: Vec<String>, artifacts: Vec<IdPath>, extras: Option<Vec<Extra>>, on_item: Channel<RunResult>) -> Result<Vec<RunResult>, String> {
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.cleaning).ok_or("A cleanup is already running.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        let now = win::now_unix();
        let mut out = Vec::new();
        let emit = |r: RunResult, out: &mut Vec<RunResult>| {
            let _ = on_item.send(r.clone());
            out.push(r);
        };
        let mut admin = Vec::new();
        // Started with "Run as administrator", the user rules and build folders would run as
        // admin on folders the environment (%TEMP%) or a scan named, with nothing checking
        // they lead where they say. Those stay with a normal start.
        let elevated = win::is_elevated();
        const ELEVATED: &str = "VibeTree is running as administrator. Start it normally to clean your own folders.";
        for id in &ids {
            let Some((action, paths)) = cleanup::rule(id) else {
                emit(skipped(id, "Unknown rule".into()), &mut out);
                continue;
            };
            if matches!(action, Action::AdminContents { .. } | Action::Drivers | Action::ComponentStore | Action::Hibernation | Action::ReservedStorage | Action::AdminFiles) {
                admin.push(id.clone());
                continue;
            }
            let _ = on_item.send(RunResult { id: id.clone(), state: "running".into(), ..Default::default() });
            let r = match action {
                Action::Contents { .. } if elevated => skipped(id, ELEVATED.into()),
                Action::Contents { .. } => match cleanup::run_user_rule(id, now) {
                    Ok(rep) => {
                        forget_emptied(&shared, &paths);
                        report(id, rep)
                    }
                    Err(e) => failed(id, format!("{e:#}")),
                },
                Action::RecycleBin => match cleanup::empty_recycle_bin() {
                    Ok(()) => RunResult { id: id.clone(), state: "done".into(), detail: "Emptied".into(), ..Default::default() },
                    Err(e) => failed(id, format!("{e:#}")),
                },
                Action::DiskCleanup => match std::process::Command::new(format!("{}\\cleanmgr.exe", win::system_dir())).spawn() {
                    Ok(_) => RunResult { id: id.clone(), state: "opened".into(), detail: "Disk Cleanup opened. Choose “Clean up system files”, then “Previous Windows installation(s)”.".into(), ..Default::default() },
                    Err(e) => failed(id, e.to_string()),
                },
                Action::Open { tool, note } => match crate::shell::open_program(&format!("{}\\{tool}", win::system_dir())) {
                    Ok(()) => RunResult { id: id.clone(), state: "opened".into(), detail: note.into(), ..Default::default() },
                    Err(e) => failed(id, format!("{e:#}")),
                },
                Action::Guide => skipped(id, "VibeTree doesn't run these steps. Follow them yourself.".into()),
                Action::AdminContents { .. } | Action::Drivers | Action::ComponentStore | Action::Hibernation | Action::ReservedStorage | Action::AdminFiles => unreachable!(),
            };
            emit(r, &mut out);
        }
        for a in &artifacts {
            let id = format!("art:{}", a.id);
            let _ = on_item.send(RunResult { id: id.clone(), state: "running".into(), ..Default::default() });
            let r = if elevated {
                skipped(&id, ELEVATED.into())
            } else if let Err(e) = crate::live(&shared) {
                skipped(&id, e)
            } else {
                remove_artifact(&shared, a)
            };
            emit(r, &mut out);
        }
        for x in extras.iter().flatten() {
            let id = format!("{}:{}", x.kind, x.id);
            let _ = on_item.send(RunResult { id: id.clone(), state: "running".into(), ..Default::default() });
            let r = if elevated {
                skipped(&id, ELEVATED.into())
            } else if let Err(e) = crate::live(&shared) {
                skipped(&id, e)
            } else {
                match x.kind.as_str() {
                    "compress" => compress(&shared, &id, x),
                    "online" => online_only(&shared, &id, x, now),
                    _ => skipped(&id, "Unknown kind".into()),
                }
            };
            emit(r, &mut out);
        }
        if !admin.is_empty() {
            for r in run_elevated(&admin, &on_item) {
                if r.state == "done" {
                    if let Some((_, paths)) = cleanup::rule(&r.id) {
                        forget_emptied(&shared, &paths);
                    }
                }
                emit(r, &mut out);
            }
        }
        log_results(&out);
        Ok(out)
    })
    .await
    .map_err(err)?
}

/// One summary line, plus a line for each item that didn't finish.
fn log_results(out: &[RunResult]) {
    let count = |s: &str| out.iter().filter(|r| r.state == s).count();
    let freed: u64 = out.iter().map(|r| r.freed).sum();
    crate::applog::info(format!(
        "cleanup: {} items, {} done, {} failed, {} skipped, {:.2} GB freed",
        out.len(),
        count("done") + count("opened"),
        count("failed"),
        count("skipped"),
        freed as f64 / 1e9
    ));
    for r in out.iter().filter(|r| r.state == "failed" || r.state == "skipped") {
        crate::applog::warn(format!("cleanup {} {}: {}", r.id, r.state, r.detail));
    }
}

fn report(id: &str, r: walk::DeleteReport) -> RunResult {
    RunResult {
        id: id.into(),
        state: "done".into(),
        freed: r.freed,
        deleted: r.deleted,
        skipped: r.skipped,
        detail: if r.skipped > 0 { format!("{} in use, left alone", plural(r.skipped, "item")) } else { String::new() },
    }
}

fn failed(id: &str, detail: String) -> RunResult {
    RunResult { id: id.into(), state: "failed".into(), detail, ..Default::default() }
}

fn skipped(id: &str, detail: String) -> RunResult {
    RunResult { id: id.into(), state: "skipped".into(), detail, ..Default::default() }
}

fn plural(n: u64, w: &str) -> String {
    if n == 1 {
        format!("1 {w}")
    } else {
        format!("{n} {w}s")
    }
}

/// Deletes a project build folder, after checking again that the id still names the folder
/// the user chose and that it is still a build folder the scan would offer (not a link), both
/// in the scan and on disk.
fn remove_artifact(shared: &Shared, a: &IdPath) -> RunResult {
    let id = format!("art:{}", a.id);
    let ok = shared.tree.read().map_err(err).and_then(|g| {
        let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
        let t = g.as_ref().ok_or("Nothing scanned")?;
        cleanup::confirm_artifact(t, a.id, &a.path).map_err(String::from)?;
        Ok(gen)
    });
    let gen = match ok {
        Ok(g) => g,
        Err(e) => return skipped(&id, e),
    };
    if let Err(e) = cleanup::confirm_artifact_on_disk(&a.path) {
        return skipped(&id, e.into());
    }
    let rep = match walk::delete_tree(&a.path) {
        Ok(r) => r,
        Err(e) => return skipped(&id, format!("{e:#}")),
    };
    // Checked before taking the lock, which the window's own commands wait on.
    let gone = crate::is_gone_on_disk(&a.path);
    if gone {
        if let Ok(mut g) = shared.tree.write() {
            if let Some(t) = g.as_mut().filter(|_| shared.gen.load(std::sync::atomic::Ordering::Acquire) == gen) {
                t.remove(a.id);
            }
        }
    } else {
        forget_emptied(shared, std::slice::from_ref(&a.path));
    }
    report(&id, rep)
}

/// After emptying folders, drops whatever no longer exists from the scan so sizes stay honest.
/// The disk is checked without holding the tree lock; removals apply only if the tree is still
/// the one the ids came from.
fn forget_emptied(shared: &Shared, paths: &[String]) {
    let (gen, mut frontier): (u64, Vec<(u32, String)>) = {
        let Ok(g) = shared.tree.read() else { return };
        let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
        let Some(t) = g.as_ref() else { return };
        (gen, paths.iter().filter_map(|p| t.find_path(p)).flat_map(|i| live_children(t, i)).collect())
    };
    let mut gone = Vec::new();
    while !frontier.is_empty() {
        let mut dirs = Vec::new();
        for (c, p) in frontier {
            match std::fs::symlink_metadata(&p) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => gone.push(c),
                Ok(m) if m.is_dir() => dirs.push(c),
                _ => {}
            }
        }
        let Ok(g) = shared.tree.read() else { return };
        let Some(t) = g.as_ref().filter(|_| shared.gen.load(std::sync::atomic::Ordering::Acquire) == gen) else { return };
        frontier = dirs.into_iter().flat_map(|d| live_children(t, d)).collect();
    }
    if let Ok(mut g) = shared.tree.write() {
        if let Some(t) = g.as_mut().filter(|_| shared.gen.load(std::sync::atomic::Ordering::Acquire) == gen) {
            for c in gone {
                t.remove(c);
            }
        }
    }
}

fn live_children(t: &Tree, i: u32) -> Vec<(u32, String)> {
    t.children(i).filter(|&c| t.flags(c) & F_GONE == 0).map(|c| (c, t.path(c))).collect()
}

/// A suggestion from the scan to act on: compress a folder, or make OneDrive files online-only.
#[derive(Deserialize, Debug)]
pub struct Extra {
    kind: String,
    id: u32,
    path: String,
}

#[derive(Serialize)]
pub struct SuggestionsDto {
    compress: Vec<cleanup::Suggestion>,
    online: Vec<cleanup::Suggestion>,
}

/// Folders worth compressing, and OneDrive folders with old files kept on this disk.
#[tauri::command]
pub async fn cleanup_suggestions(state: State<'_, Shared>) -> Result<SuggestionsDto, String> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let g = shared.tree.read().map_err(err)?;
        let now = win::now_unix();
        Ok(match crate::live_tree(&g, &shared) {
            Some(t) => SuggestionsDto { compress: cleanup::compress_candidates(t, now), online: cleanup::onedrive_candidates(t, now) },
            None => SuggestionsDto { compress: vec![], online: vec![] },
        })
    })
    .await
    .map_err(err)?
}

/// NTFS-compresses a folder with Windows' own `compact`, after checking again that it is the
/// folder the user chose. Reversible with `compact /u /s`.
fn compress(shared: &Shared, id: &str, x: &Extra) -> RunResult {
    let ok = shared.tree.read().map_err(err).and_then(|g| {
        let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
        let t = g.as_ref().ok_or("Nothing scanned")?;
        cleanup::confirm_compress(t, x.id, &x.path).map_err(String::from)?;
        Ok(gen)
    });
    let gen = match ok {
        Ok(g) => g,
        Err(e) => return skipped(id, e),
    };
    if !real_dir(&x.path) {
        return skipped(id, "The folder isn't there anymore".into());
    }
    let before = walk::measure(&x.path, 0).0;
    // Not `compact /s`: it follows junctions and would compress folders outside this one.
    let mut n = Compressed::default();
    compress_tree(std::path::Path::new(&x.path), 0, cluster_of(&x.path), &mut n);
    let after = walk::measure(&x.path, 0).0;
    let freed = before.saturating_sub(after);
    crate::applog::info(format!("compress: {} files compressed, {} left as they were, {} too small or already compressed, {} links skipped", n.done, n.failed, n.skipped, n.links));
    apply_file_sizes(shared, gen, x.id, &x.path, &n.changed, F_COMPRESSED, 0, (F_COMPRESSED, 0));
    if n.done == 0 && n.failed > 0 {
        return failed(id, format!("None of its {} files could be compressed. They may be open in another program.", n.failed));
    }
    if n.done == 0 && freed == 0 {
        return skipped(id, "Nothing in it could be compressed or opened".into());
    }
    let left = if n.failed > 0 { format!(" {} files in use or not compressible were left as they were.", n.failed) } else { String::new() };
    RunResult { id: id.into(), state: "done".into(), freed, detail: format!("Compressed.{left} To undo, run compact /u /s in that folder (it also follows links inside it)."), ..Default::default() }
}

/// An existing folder that is not a junction, symlink or other reparse point.
fn real_dir(path: &str) -> bool {
    matches!(std::fs::symlink_metadata(path), Ok(m) if m.is_dir() && !m.file_type().is_symlink() && std::os::windows::fs::MetadataExt::file_attributes(&m) & 0x400 == 0)
}

/// The volume's cluster size, or 4 KiB (NTFS's usual) when Windows can't say.
fn cluster_of(path: &str) -> u64 {
    match cleanup::cluster_size(path) {
        0 => 4096,
        c => c,
    }
}

#[derive(Default)]
struct Compressed {
    done: u64,
    failed: u64,
    links: u64,
    /// Too small to gain anything, in a compressed format, or compressed already.
    skipped: u64,
    /// Files changed, with what each takes on disk afterwards.
    changed: Vec<(std::path::PathBuf, u64)>,
}

/// After compressing or uncompressing, sets the new size of each changed file in the scan,
/// so the folder still adds up to its contents. Ids are found under the read lock, and the
/// sizes go in under the write lock only if the scan is still the one `gen` names.
/// `root_flags` (set, clear) apply to the folder itself.
#[allow(clippy::too_many_arguments)]
fn apply_file_sizes(shared: &Shared, gen: u64, root: u32, root_path: &str, changed: &[(std::path::PathBuf, u64)], set: u16, clear: u16, root_flags: (u16, u16)) {
    use std::collections::HashMap;
    let same = |shared: &Shared| shared.gen.load(std::sync::atomic::Ordering::Acquire) == gen;
    let ids: Vec<(u32, u64)> = {
        let Ok(g) = shared.tree.read() else { return };
        let Some(t) = g.as_ref().filter(|_| same(shared)) else { return };
        if root == 0 || root as usize >= t.len() || t.is_gone(root) {
            return;
        }
        let rl = root_path.trim_end_matches('\\');
        let mut kids: HashMap<u32, HashMap<String, u32>> = HashMap::new();
        let mut out = Vec::with_capacity(changed.len());
        'files: for (p, alloc) in changed {
            let s = p.to_string_lossy();
            let Some(rest) = s.get(..rl.len()).filter(|h| h.eq_ignore_ascii_case(rl)).and_then(|_| s.get(rl.len()..)) else { continue };
            let mut cur = root;
            for part in rest.split('\\').filter(|x| !x.is_empty()) {
                let names = kids.entry(cur).or_insert_with(|| t.children(cur).filter(|&c| t.flags(c) & F_GONE == 0).map(|c| (t.name(c).to_lowercase(), c)).collect());
                match names.get(&part.to_lowercase()) {
                    Some(&c) => cur = c,
                    None => continue 'files,
                }
            }
            // A second name of a hard-linked file holds no bytes of its own in the scan.
            if cur != root && !t.is_dir(cur) && t.flags(cur) & F_LINK_ALIAS == 0 {
                out.push((cur, *alloc));
            }
        }
        out
    };
    let Ok(mut g) = shared.tree.write() else { return };
    let Some(t) = g.as_mut().filter(|_| same(shared)) else { return };
    for (i, alloc) in ids {
        t.update_alloc(i, alloc, set, clear);
    }
    if !t.is_gone(root) {
        let a = t.alloc(root);
        t.update_alloc(root, a, root_flags.0, root_flags.1);
    }
}

/// Turns on NTFS compression for `dir`, so new files compress too, and for every file below
/// it that can shrink. Junctions, symbolic links and cloud placeholders are left alone and
/// never followed.
fn compress_tree(dir: &std::path::Path, depth: u32, cluster: u64, n: &mut Compressed) {
    use std::os::windows::fs::MetadataExt;
    const REPARSE: u32 = 0x400;
    const COMPRESSED: u32 = 0x800;
    const LEAVE: u32 = 0x1000 | 0x4000 | 0x0040_0000; // offline, encrypted, recall on data access
    if depth > 64 {
        return;
    }
    if !set_compression(dir, true) {
        n.failed += 1;
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        let a = m.file_attributes();
        if a & REPARSE != 0 {
            n.links += 1;
        } else if m.is_dir() {
            compress_tree(&p, depth + 1, cluster, n);
        } else if a & LEAVE != 0 {
            // Not this file's data to rewrite here.
        } else if a & COMPRESSED != 0 || !cleanup::compressible_file(&e.file_name().to_string_lossy(), m.len().div_ceil(cluster) * cluster, cluster) {
            n.skipped += 1;
        } else if wof_backed(&p) {
            // Already packed more tightly than NTFS compression can; setting that would unpack it.
            n.skipped += 1;
        } else if set_compression(&p, false) {
            n.done += 1;
            let after = cleanup::file_bytes(&p.to_string_lossy());
            n.changed.push((p, after));
        } else {
            n.failed += 1;
        }
    }
}

/// `path` as a NUL-terminated `\\?\` path, so CreateFileW takes paths past 260 characters.
fn wide_path(path: &std::path::Path) -> Vec<u16> {
    let mut w = match path.to_str() {
        Some(s) => win::long_path(s),
        None => std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).collect(),
    };
    w.push(0);
    w
}

/// Opens a file or folder for changing its compression, never following a link at its name.
fn open_rw(path: &std::path::Path, dir: bool) -> Option<win::Handle> {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    let wide = wide_path(path);
    let flags = FILE_FLAG_OPEN_REPARSE_POINT | if dir { FILE_FLAG_BACKUP_SEMANTICS } else { 0 };
    win::Handle::valid(unsafe { CreateFileW(wide.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, flags, std::ptr::null_mut()) })
}

/// Sets NTFS compression on (`COMPRESSION_FORMAT_DEFAULT`) or off (`COMPRESSION_FORMAT_NONE`).
fn set_format(h: &win::Handle, format: u16) -> bool {
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_COMPRESSION;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut got = 0u32;
    unsafe { DeviceIoControl(h.0, FSCTL_SET_COMPRESSION, (&format as *const u16).cast(), 2, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut()) != 0 }
}

fn set_compression(path: &std::path::Path, dir: bool) -> bool {
    use windows_sys::Win32::Storage::FileSystem::COMPRESSION_FORMAT_DEFAULT;
    open_rw(path, dir).is_some_and(|h| set_format(&h, COMPRESSION_FORMAT_DEFAULT))
}

// ---- WOF compression and uncompressing, unelevated and in-process ----

const FSCTL_SET_EXTERNAL_BACKING: u32 = 0x0009_030C;
const FSCTL_GET_EXTERNAL_BACKING: u32 = 0x0009_0310;
const FSCTL_DELETE_EXTERNAL_BACKING: u32 = 0x0009_0314;
const ERROR_OBJECT_NOT_EXTERNALLY_BACKED: u32 = 342;
const WOF_CURRENT_VERSION: u32 = 1;
const WOF_PROVIDER_FILE: u32 = 2;
const FILE_PROVIDER_CURRENT_VERSION: u32 = 1;
/// Balanced WOF algorithm (fast reads/writes).
pub const WOF_XPRESS8K: u32 = 2;
/// Maximum WOF algorithm (best ratio for cold folders & older games).
pub const WOF_LZX: u32 = 1;

#[repr(C)]
struct WofFileInput {
    wof_version: u32,
    provider: u32,
    file_version: u32,
    algorithm: u32,
    flags: u32,
}

fn has_anticheat_or_directstorage(dir: &std::path::Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        if matches!(name.as_str(), "dstorage.dll" | "dstoragecore.dll" | "easyanticheat" | "easyanticheat_eos" | "battleye" | "vgk.sys") {
            return true;
        }
    }
    false
}

fn set_wof_file(path: &std::path::Path, algo: u32) -> bool {
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let Some(h) = open_rw(path, false) else { return false };
    let input = WofFileInput { wof_version: WOF_CURRENT_VERSION, provider: WOF_PROVIDER_FILE, file_version: FILE_PROVIDER_CURRENT_VERSION, algorithm: algo, flags: 0 };
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(h.0, FSCTL_SET_EXTERNAL_BACKING, (&input as *const WofFileInput).cast(), std::mem::size_of::<WofFileInput>() as u32, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut()) != 0
    }
}

/// Whether a file is WOF-compressed. The WOF driver hides its reparse point from programs,
/// so the attributes don't show it; the driver itself is asked.
fn wof_backed(path: &std::path::Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let wide = wide_path(path);
    let Some(h) = win::Handle::valid(unsafe { CreateFileW(wide.as_ptr(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, std::ptr::null_mut()) }) else {
        return false;
    };
    let mut out = [0u8; 64];
    let mut got = 0u32;
    unsafe { DeviceIoControl(h.0, FSCTL_GET_EXTERNAL_BACKING, std::ptr::null(), 0, out.as_mut_ptr().cast(), out.len() as u32, &mut got, std::ptr::null_mut()) != 0 }
}

/// Uncompresses one file: drops its WOF backing, or turns its NTFS compression off.
fn uncompress_file(path: &std::path::Path, wof: bool) -> bool {
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let Some(h) = open_rw(path, false) else { return false };
    if wof {
        let mut got = 0u32;
        // Opening a WOF file for writing can already expand it; then nothing is left to drop.
        let ok = unsafe { DeviceIoControl(h.0, FSCTL_DELETE_EXTERNAL_BACKING, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut()) != 0 };
        ok || win::last_error() == ERROR_OBJECT_NOT_EXTERNALLY_BACKED
    } else {
        set_format(&h, 0) // COMPRESSION_FORMAT_NONE
    }
}

fn wof_compress_tree(dir: &std::path::Path, algo: u32, depth: u32, cluster: u64, n: &mut Compressed) {
    use std::os::windows::fs::MetadataExt;
    const REPARSE: u32 = 0x400;
    const SKIP: u32 = 0x200 | 0x800 | 0x1000 | 0x4000 | 0x0004_0000 | 0x0040_0000; // sparse, compressed, offline, encrypted, recall on open/data
    if depth > 64 || has_anticheat_or_directstorage(dir) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        let a = m.file_attributes();
        if a & REPARSE != 0 {
            n.links += 1;
        } else if m.is_dir() {
            wof_compress_tree(&p, algo, depth + 1, cluster, n);
        } else if a & SKIP != 0 || !cleanup::compressible_file(&e.file_name().to_string_lossy(), m.len().div_ceil(cluster) * cluster, cluster) {
            n.skipped += 1;
        } else if set_wof_file(&p, algo) {
            n.done += 1;
            let after = cleanup::file_bytes(&p.to_string_lossy());
            n.changed.push((p, after));
        } else {
            n.failed += 1;
        }
    }
}

/// Uncompresses what is compressed below `dir`, NTFS or WOF, and turns compression off for
/// its folders. Reparse points that show (junctions, symlinks, OneDrive placeholders, app
/// execution aliases) are left alone and never followed; files that aren't compressed aren't
/// touched.
fn uncompress_tree(dir: &std::path::Path, depth: u32, n: &mut Compressed) {
    use std::os::windows::fs::MetadataExt;
    const REPARSE: u32 = 0x400;
    const COMPRESSED: u32 = 0x800;
    if depth > 64 {
        return;
    }
    if let Ok(m) = std::fs::symlink_metadata(dir) {
        if m.file_attributes() & COMPRESSED != 0 {
            if let Some(h) = open_rw(dir, true) {
                set_format(&h, 0);
            }
        }
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        let a = m.file_attributes();
        if a & REPARSE != 0 {
            n.links += 1;
            continue;
        }
        if m.is_dir() {
            uncompress_tree(&p, depth + 1, n);
            continue;
        }
        let (ntfs, wof) = (a & COMPRESSED != 0, wof_backed(&p));
        if !ntfs && !wof {
            n.skipped += 1;
        } else if (!wof || uncompress_file(&p, true)) && (!ntfs || uncompress_file(&p, false)) {
            n.done += 1;
            let after = cleanup::file_bytes(&p.to_string_lossy());
            n.changed.push((p, after));
        } else {
            n.failed += 1;
        }
    }
}

#[derive(Serialize)]
pub struct WofResultDto {
    pub done: u64,
    pub failed: u64,
    pub links: u64,
    /// Files left as they were: too small to gain, already compressed, or (when
    /// uncompressing) not compressed.
    pub skipped: u64,
    pub before: u64,
    pub after: u64,
    pub freed: u64,
}

/// Strictly unelevated in-process WOF compression (`algo`: `"xpress8k"` or `"lzx"`).
/// Never passes arbitrary paths to the elevated broker and never follows junctions.
#[tauri::command]
pub async fn wof_compress_folder(state: State<'_, Shared>, item: IdPath, algo: String) -> Result<WofResultDto, String> {
    if win::is_elevated() {
        return Err("WOF compression runs only as a standard user.".into());
    }
    let code = match algo.as_str() {
        "lzx" => WOF_LZX,
        _ => WOF_XPRESS8K,
    };
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.cleaning).ok_or("Cleanup is already running.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        crate::live(&shared)?;
        let gen = shared.tree.read().map_err(err).and_then(|g| {
            let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
            let t = g.as_ref().ok_or("Nothing scanned")?;
            cleanup::confirm_compress(t, item.id, &item.path).map_err(String::from)?;
            Ok(gen)
        })?;
        if !real_dir(&item.path) {
            return Err("The folder isn't there anymore.".into());
        }
        let path = std::path::Path::new(&item.path);
        if has_anticheat_or_directstorage(path) {
            return Err("Skipped: this folder contains DirectStorage or kernel anti-cheat files that shouldn't be WOF-compressed.".into());
        }
        let before = walk::measure(&item.path, 0).0;
        let mut n = Compressed::default();
        wof_compress_tree(path, code, 0, cluster_of(&item.path), &mut n);
        let after = walk::measure(&item.path, 0).0;
        crate::applog::info(format!("wof compress: {} files compressed, {} left as they were, {} too small or already compressed, {} links skipped", n.done, n.failed, n.skipped, n.links));
        apply_file_sizes(&shared, gen, item.id, &item.path, &n.changed, F_WOF, 0, (0, 0));
        Ok(WofResultDto { done: n.done, failed: n.failed, links: n.links, skipped: n.skipped, before, after, freed: before.saturating_sub(after) })
    })
    .await
    .map_err(err)?
}

/// Reverses WOF or NTFS compression in a folder VibeTree would compress, without following
/// junctions, and only when the drive has room for the files at full size.
#[tauri::command]
pub async fn uncompress_folder(state: State<'_, Shared>, item: IdPath) -> Result<WofResultDto, String> {
    if win::is_elevated() {
        return Err("Uncompressing runs only as a standard user.".into());
    }
    let shared = state.inner().clone();
    let busy = Busy::claim(&shared, |i| &i.cleaning).ok_or("Cleanup is already running.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        crate::live(&shared)?;
        let (gen, full) = shared.tree.read().map_err(err).and_then(|g| {
            let gen = shared.gen.load(std::sync::atomic::Ordering::Acquire);
            let t = g.as_ref().ok_or("Nothing scanned")?;
            cleanup::confirm_uncompress(t, item.id, &item.path).map_err(String::from)?;
            Ok((gen, t.size(item.id)))
        })?;
        if !real_dir(&item.path) {
            return Err("The folder isn't there anymore.".into());
        }
        let before = walk::measure(&item.path, 0).0;
        // Uncompressed, the files take about their full size again.
        let grow = full.saturating_sub(before);
        let (total, free) = win::disk_space(&item.path).ok_or("Couldn't read the drive's free space.")?;
        let margin = (1u64 << 30).max(total / 50);
        if grow.saturating_add(margin) > free {
            return Err(format!("Not enough free space: uncompressed, this folder needs about {} more, and {} should stay free.", vt_core::findings::size(grow), vt_core::findings::size(margin)));
        }
        let mut n = Compressed::default();
        uncompress_tree(std::path::Path::new(&item.path), 0, &mut n);
        let after = walk::measure(&item.path, 0).0;
        crate::applog::info(format!("uncompress: {} files uncompressed, {} left as they were, {} not compressed, {} links skipped", n.done, n.failed, n.skipped, n.links));
        apply_file_sizes(&shared, gen, item.id, &item.path, &n.changed, 0, F_WOF | F_COMPRESSED, (0, F_WOF | F_COMPRESSED));
        Ok(WofResultDto { done: n.done, failed: n.failed, links: n.links, skipped: n.skipped, before, after, freed: 0 })
    })
    .await
    .map_err(err)?
}

const FILE_ATTRIBUTE_PINNED: u32 = 0x0008_0000;

enum Unpin {
    /// Set to online-only.
    Done,
    /// "Always keep on this device": left alone.
    Kept,
    /// Couldn't be asked: gone, a link, or an odd name.
    Failed,
    /// The cloud API refused; `attrib -P +U` may still work.
    TryAttrib,
}

/// Asks the cloud provider (OneDrive) to keep one file online only. Files the user set to
/// "Always keep on this device" are left alone.
fn unpin(path: &str) -> Unpin {
    use windows_sys::Win32::Storage::CloudFilters::{CfSetPinState, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, GetFileAttributesW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING};
    let mut wide = win::long_path(path);
    wide.push(0);
    let a = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if a == INVALID_FILE_ATTRIBUTES {
        return Unpin::Failed;
    }
    if a & FILE_ATTRIBUTE_PINNED != 0 {
        return Unpin::Kept;
    }
    if path.contains('*') || path.contains('?') {
        return Unpin::Failed;
    }
    let h = unsafe { CreateFileW(wide.as_ptr(), FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, std::ptr::null_mut()) };
    let Some(h) = win::Handle::valid(h) else { return Unpin::TryAttrib };
    // Refuse symlinks/junctions (non-cloud reparse points).
    if let Some((_, true)) = walk::link_state(&h) {
        return Unpin::Failed;
    }
    if unsafe { CfSetPinState(h.0, CF_PIN_STATE_UNPINNED, CF_SET_PIN_FLAG_NONE, std::ptr::null_mut()) } >= 0 {
        Unpin::Done
    } else {
        Unpin::TryAttrib
    }
}

/// Makes the old local files of a OneDrive folder online-only. OneDrive frees the space
/// itself over the next minutes, so nothing is counted as freed here.
fn online_only(shared: &Shared, id: &str, x: &Extra, now: i64) -> RunResult {
    let files = shared.tree.read().map_err(err).and_then(|g| {
        let t = g.as_ref().ok_or("Nothing scanned")?;
        cleanup::online_files(t, x.id, &x.path, now).map_err(String::from)
    });
    let files = match files {
        Ok(f) => f,
        Err(e) => return skipped(id, e),
    };
    let (mut done, mut kept, mut failed_n) = (0u64, 0u64, 0u64);
    // attrib.exe, Microsoft's documented way for OneDrive, starts a process per file. When its
    // first few tries all fail the same way it won't start working, so it isn't tried again.
    const ATTRIB_TRIES: u64 = 3;
    let (mut attrib_ok, mut attrib_failed, mut attrib_code, mut attrib_mixed) = (0u64, 0u64, None::<Option<i32>>, false);
    for f in &files {
        match unpin(f) {
            Unpin::Done => done += 1,
            Unpin::Kept => kept += 1,
            Unpin::Failed => failed_n += 1,
            Unpin::TryAttrib if attrib_ok == 0 && !attrib_mixed && attrib_failed >= ATTRIB_TRIES => failed_n += 1,
            Unpin::TryAttrib => match system_tool("attrib.exe").args(["-P", "+U"]).arg(f).status() {
                Ok(s) if s.success() => {
                    done += 1;
                    attrib_ok += 1;
                }
                st => {
                    failed_n += 1;
                    attrib_failed += 1;
                    let code = st.ok().and_then(|s| s.code());
                    match attrib_code {
                        None => attrib_code = Some(code),
                        Some(c) if c != code => attrib_mixed = true,
                        Some(_) => {}
                    }
                }
            },
        }
    }
    let mut detail = format!("{} set to online-only. OneDrive frees the space over the next few minutes.", plural(done, "file"));
    if kept > 0 {
        detail.push_str(&format!(" {} you keep on this device left alone.", plural(kept, "file")));
    }
    if failed_n > 0 {
        detail.push_str(&format!(" {} couldn't be changed.", plural(failed_n, "file")));
    }
    RunResult { id: id.into(), state: if done > 0 || failed_n == 0 { "done" } else { "failed" }.into(), deleted: done, skipped: kept + failed_n, detail, ..Default::default() }
}

// ---------- elevated part ----------

/// Long enough for DISM's component cleanup, which can take most of an hour on its own.
const ADMIN_RULE_TIMEOUT: Duration = Duration::from_secs(90 * 60);

fn run_elevated(ids: &[String], on_item: &Channel<RunResult>) -> Vec<RunResult> {
    let mut job = match elevate::Job::new("clean") {
        Ok(j) => j,
        Err(e) => return ids.iter().map(|id| skipped(id, format!("{e:#}"))).collect(),
    };
    let status = job.out.join("status.json");
    let read = || std::fs::read(&status).ok().and_then(|b| serde_json::from_slice::<Vec<RunResult>>(&b).ok()).unwrap_or_default();
    let proc = match job.start_with_ids("--vt-clean", ids) {
        Ok(p) => p,
        Err(e) => return ids.iter().map(|id| skipped(id, e.to_string())).collect(),
    };
    let deadline = Instant::now() + ADMIN_RULE_TIMEOUT * ids.len() as u32;
    let mut sent: Vec<(String, String)> = Vec::new();
    let mut timed_out = false;
    loop {
        let done = proc.poll(400).is_some();
        for r in read() {
            if !sent.iter().any(|(i, s)| i == &r.id && s == &r.state) {
                sent.retain(|(i, _)| i != &r.id);
                sent.push((r.id.clone(), r.state.clone()));
                if r.state == "running" {
                    let _ = on_item.send(r);
                }
            }
        }
        if done {
            break;
        }
        if Instant::now() > deadline {
            timed_out = true;
            break;
        }
    }
    let got = read();
    let unfinished = if timed_out { "The administrator helper is still working; check again later".to_string() } else { format!("The helper stopped before finishing{}", proc.note_suffix()) };
    ids.iter()
        .map(|id| got.iter().find(|r| &r.id == id).cloned().filter(|r| r.state != "running" && r.state != "queued").unwrap_or_else(|| failed(id, unfinished.clone())))
        .collect()
}

/// `--vt-clean <jobs.json> <sha256> <outdir>`: elevated. Reads rule ids and runs the admin ones.
pub fn helper_main(args: &[String]) -> i32 {
    let Some((bytes, out, _pin)) = helper::open_job(args) else { return 2 };
    let Ok(ids) = serde_json::from_slice::<Vec<String>>(&bytes) else { return 2 };
    let status_file = out.join("status.json");
    let mut status: Vec<RunResult> = ids.iter().map(|id| RunResult { id: id.clone(), state: "queued".into(), ..Default::default() }).collect();
    let write = |s: &[RunResult]| helper::write_atomic(&status_file, &serde_json::to_vec(s).unwrap_or_default());
    write(&status);
    let now = win::now_unix();
    for k in 0..status.len() {
        let id = status[k].id.clone();
        status[k].state = "running".into();
        write(&status);
        status[k] = match cleanup::rule(&id) {
            Some((Action::AdminContents { older_than_hours }, paths)) => match cleanup::run_contents(&paths, older_than_hours, now, true) {
                Ok(r) => report(&id, r),
                Err(e) => failed(&id, format!("{e:#}")),
            },
            Some((Action::Drivers, _)) => remove_old_drivers(&id),
            Some((Action::ComponentStore, _)) => component_cleanup(&id),
            Some((Action::Hibernation, paths)) => hibernation_off(&id, &paths),
            Some((Action::ReservedStorage, _)) => reserved_storage_off(&id),
            Some((Action::AdminFiles, paths)) => match cleanup::delete_files(&paths) {
                Ok(r) => report(&id, r),
                Err(e) => failed(&id, format!("{e:#}")),
            },
            _ => failed(&id, "Not an administrator rule".into()),
        };
        write(&status);
    }
    0
}

/// A Windows tool from System32 (never found through PATH), with no window and no stdio:
/// it must not hold the helper's stderr pipe open, which the broker reads to the end.
fn system_tool(rel: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    let mut c = std::process::Command::new(format!("{}\\{rel}", win::system_dir()));
    c.creation_flags(0x0800_0000).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

/// Makes a restore point, or confirms one from the last 24 hours exists (Windows makes at
/// most one a day). False when System Protection is off or Windows refused.
fn ensure_restore_point() -> bool {
    let script = "try { Checkpoint-Computer -Description 'VibeTree: before removing old drivers' -RestorePointType MODIFY_SETTINGS -ErrorAction Stop } catch { }; \
                  $r = Get-ComputerRestorePoint | Sort-Object SequenceNumber | Select-Object -Last 1; \
                  if (-not $r) { exit 3 }; \
                  if (((Get-Date) - $r.ConvertToDateTime($r.CreationTime)).TotalHours -gt 24) { exit 3 }; exit 0";
    system_tool("WindowsPowerShell\\v1.0\\powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).status().map(|s| s.success()).unwrap_or(false)
}

fn remove_old_drivers(id: &str) -> RunResult {
    let olds = cleanup::old_drivers();
    if olds.is_empty() {
        return RunResult { id: id.into(), state: "done".into(), detail: "No old driver versions found".into(), ..Default::default() };
    }
    if !ensure_restore_point() {
        return skipped(id, "No drivers were removed: Windows couldn't make a restore point. Turn on System Protection for the system drive, then try again.".into());
    }
    let (mut freed, mut removed, mut kept) = (0u64, 0u64, 0u64);
    for d in &olds {
        // No /force: Windows refuses to remove a package a device is using.
        let ok = system_tool("pnputil.exe").args(["/delete-driver", &d.published]).status().map(|s| s.success()).unwrap_or(false);
        if ok {
            freed += d.bytes;
            removed += 1;
        } else {
            kept += 1;
        }
    }
    let detail = if kept > 0 { format!("{} still in use, kept by Windows.", plural(kept, "package")) } else { String::new() };
    RunResult { id: id.into(), state: if removed > 0 || kept == 0 { "done" } else { "failed" }.into(), freed, deleted: removed, skipped: kept, detail }
}

/// `powercfg /hibernate off`; Windows deletes hiberfil.sys itself.
fn hibernation_off(id: &str, paths: &[String]) -> RunResult {
    let before: u64 = paths.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    match system_tool("powercfg.exe").args(["/hibernate", "off"]).status() {
        Ok(s) if s.success() => {
            let gone = paths.iter().all(|p| crate::is_gone_on_disk(p));
            RunResult { id: id.into(), state: "done".into(), freed: if gone { before } else { 0 }, detail: if gone { "Hibernation is off. Turn it back on with powercfg /hibernate on.".into() } else { "Hibernation is off. The file goes away after the next restart.".into() }, ..Default::default() }
        }
        Ok(s) => failed(id, format!("powercfg finished with code {}", s.code().unwrap_or(-1))),
        Err(e) => failed(id, e.to_string()),
    }
}

fn reserved_storage_off(id: &str) -> RunResult {
    let drive = format!("{}\\", &win::windows_dir()[..2]);
    let before = win::disk_space(&drive).map(|s| s.1).unwrap_or(0);
    let st = system_tool("dism.exe").args(["/Online", "/Set-ReservedStorageState", "/State:Disabled", "/Quiet"]).status();
    let after = win::disk_space(&drive).map(|s| s.1).unwrap_or(0);
    match st {
        Ok(s) if s.success() => RunResult { id: id.into(), state: "done".into(), freed: after.saturating_sub(before), detail: "Reserved storage is off. Freed space is measured from the drive's free space.".into(), ..Default::default() },
        Ok(s) => failed(id, format!("DISM finished with code {}. Windows refuses while an update is being installed; try again after restarting.", s.code().unwrap_or(-1))),
        Err(e) => failed(id, e.to_string()),
    }
}

fn component_cleanup(id: &str) -> RunResult {
    let drive = format!("{}\\", &win::windows_dir()[..2]);
    let before = win::disk_space(&drive).map(|s| s.1).unwrap_or(0);
    let st = system_tool("dism.exe").args(["/Online", "/Cleanup-Image", "/StartComponentCleanup", "/Quiet"]).status();
    let after = win::disk_space(&drive).map(|s| s.1).unwrap_or(0);
    match st {
        Ok(s) if s.success() => RunResult { id: id.into(), state: "done".into(), freed: after.saturating_sub(before), detail: "Freed space is measured from the drive's free space".into(), ..Default::default() },
        Ok(s) => failed(id, format!("DISM finished with code {}", s.code().unwrap_or(-1))),
        Err(e) => failed(id, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressed(p: &std::path::Path) -> bool {
        std::os::windows::fs::MetadataExt::file_attributes(&std::fs::metadata(p).unwrap()) & 0x800 != 0
    }

    #[test]
    fn compression_never_follows_junctions() {
        let base = std::env::temp_dir().join(format!("vt-compress-junction-{}", std::process::id()));
        let (inside, outside) = (base.join("in"), base.join("out"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(inside.join("own.txt"), "a".repeat(200_000)).unwrap();
        std::fs::write(outside.join("other.txt"), "b".repeat(200_000)).unwrap();
        let link = inside.join("link");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&outside).output().unwrap().status.success();
        let mut n = Compressed::default();
        compress_tree(&inside, 0, 4096, &mut n);
        let (own, other) = (compressed(&inside.join("own.txt")), compressed(&outside.join("other.txt")));
        if made {
            let _ = std::fs::remove_dir(&link);
        }
        let _ = std::fs::remove_dir_all(&base);
        assert!(made, "the junction couldn't be made");
        assert!(own && n.done == 1 && n.links == 1);
        assert!(!other, "a file behind a junction was compressed");
    }

    /// Only temp files this test makes are compressed and uncompressed.
    #[test]
    fn compress_and_uncompress_skip_what_they_should() {
        let base = std::env::temp_dir().join(format!("vt-uncompress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (u, c) = (base.join("u"), base.join("c"));
        std::fs::create_dir_all(&u).unwrap();
        std::fs::create_dir_all(&c).unwrap();
        let big = "a".repeat(300_000);
        for f in ["wof.txt", "ntfs.txt", "plain.txt"] {
            std::fs::write(u.join(f), &big).unwrap();
        }
        std::fs::write(u.join("tiny.txt"), "a").unwrap();
        for f in ["big.txt", "packed.zip", "wof.txt"] {
            std::fs::write(c.join(f), &big).unwrap();
        }
        std::fs::write(c.join("tiny.txt"), "a").unwrap();
        let set = set_wof_file(&u.join("wof.txt"), WOF_XPRESS8K) && set_compression(&u.join("ntfs.txt"), false) && set_wof_file(&c.join("wof.txt"), WOF_XPRESS8K);
        let detected = (wof_backed(&u.join("wof.txt")), wof_backed(&u.join("plain.txt")));
        let mut n = Compressed::default();
        uncompress_tree(&u, 0, &mut n);
        let after = (wof_backed(&u.join("wof.txt")), compressed(&u.join("ntfs.txt")), compressed(&u.join("plain.txt")));
        let mut k = Compressed::default();
        compress_tree(&c, 0, 4096, &mut k);
        let kept = wof_backed(&c.join("wof.txt")) && !compressed(&c.join("wof.txt"));
        let packed = (compressed(&c.join("big.txt")), compressed(&c.join("packed.zip")), compressed(&c.join("tiny.txt")));
        let _ = std::fs::remove_dir_all(&base);
        assert!(set, "couldn't compress the test files");
        assert_eq!(detected, (true, false), "WOF files are told apart from plain ones");
        assert_eq!(after, (false, false, false));
        assert_eq!((n.done, n.skipped, n.failed), (2, 2, 0), "only the two compressed files are touched");
        assert_eq!(n.changed.len(), 2);
        assert_eq!(packed, (true, false, false));
        assert!(kept, "a WOF-compressed file stays as it was");
        assert_eq!((k.done, k.skipped, k.failed), (1, 3, 0), "tiny, already-compressed formats and WOF files are skipped");
    }
}
