//! The uninstall queue.
//!
//! Per-user apps (HKCU) are removed in this process, and only when it is unelevated: any
//! unelevated program can write an HKCU uninstall command, so an elevated VibeTree skips
//! them. Machine-wide apps go to one elevated helper (one UAC prompt for the whole batch).
//! The helper is handed app ids only; it reads each command from the registry itself, so
//! nothing an unelevated process writes decides what runs elevated.
//!
//! Jobs run one at a time — Windows Installer can only run one MSI at a time anyway —
//! silent ones first, ones that need clicks last. Each job runs inside a job object and
//! counts as finished when every process it started has exited (uninstallers often
//! relaunch themselves from %TEMP%). Afterwards the registry is checked to confirm removal;
//! after a clean exit it is checked for a while longer, since some uninstallers hand off to
//! a process outside the job. Cancelling stops the batch after the app that is running.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::State;
use vt_core::{apps, win};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_SUSPENDED, PROCESS_INFORMATION,
    STARTUPINFOW,
};

use crate::{elevate, err, helper, Busy, Shared};

#[derive(Default)]
pub struct AppsState {
    cache: Mutex<Option<(Vec<apps::App>, apps::Tracking)>>,
    queue: Mutex<Vec<JobStatus>>,
    pub running: AtomicBool,
    cancel: Arc<AtomicBool>,
    /// The running elevated batch's cancel marker, if there is one.
    helper_cancel: Mutex<Option<PathBuf>>,
}

impl AppsState {
    pub fn cached_names(&self) -> Vec<String> {
        self.cache.lock().ok().and_then(|g| g.as_ref().map(|c| c.0.iter().map(|a| a.name.clone()).collect())).unwrap_or_default()
    }
}

/// One uninstaller may take this long before it is stopped.
const JOB_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// After an uninstaller exits 0 with its app still listed, the listing is watched this long.
const SETTLE: Duration = Duration::from_secs(45);
const UNCONFIRMED: &str = "The uninstaller finished, but the app is still listed. It may still be running, or it was cancelled. Check again in a moment.";
const ELEVATED: &str = "VibeTree is running as administrator. Start it normally to uninstall apps installed for your account only.";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct JobStatus {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub mode: String,
    pub method: String,
    /// queued, running, removed, unconfirmed, failed, cancelled, skipped. `unconfirmed`: the
    /// uninstaller exited 0 but the app was still listed after waiting [`SETTLE`].
    pub state: String,
    pub detail: String,
    pub seconds: u64,
}

#[derive(Serialize)]
pub struct AppsDto {
    apps: Vec<apps::App>,
    tracking: apps::Tracking,
}

#[tauri::command]
pub async fn apps_list(state: State<'_, Shared>, refresh: bool) -> Result<AppsDto, String> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !refresh {
            if let Some((a, t)) = shared.apps.cache.lock().map_err(err)?.clone() {
                return Ok(AppsDto { apps: a, tracking: t });
            }
        }
        let g = shared.tree.read().map_err(err)?;
        let (a, t) = apps::list(g.as_ref(), win::now_unix());
        drop(g);
        *shared.apps.cache.lock().map_err(err)? = Some((a.clone(), t.clone()));
        Ok(AppsDto { apps: a, tracking: t })
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub fn apps_queue_status(state: State<'_, Shared>) -> (bool, Vec<JobStatus>) {
    (state.apps.running.load(Relaxed), state.apps.queue.lock().map(|q| q.clone()).unwrap_or_default())
}

/// Starts uninstalling `ids` (or cancels the queue when `cancel` is true).
/// Async: without a cached list, setting up reads the whole uninstall registry.
#[tauri::command]
pub async fn apps_uninstall(state: State<'_, Shared>, ids: Vec<String>, cancel: bool) -> Result<(), String> {
    let shared = state.inner().clone();
    if cancel {
        shared.apps.cancel.store(true, Relaxed);
        if let Some(m) = shared.apps.helper_cancel.lock().map_err(err)?.as_ref() {
            let _ = std::fs::write(m, b"1");
        }
        return Ok(());
    }
    let busy = Busy::claim(&shared, |i| &i.apps.running).ok_or("An uninstall batch is already running.")?;
    // Cleared here, not on the blocking thread, so a cancel sent during setup still counts.
    shared.apps.cancel.store(false, Relaxed);
    // Returns once the queue is set up, so the first status poll already sees it.
    tauri::async_runtime::spawn_blocking(move || start(shared, busy, ids)).await.map_err(err)?
}

fn start(shared: Shared, busy: Busy, ids: Vec<String>) -> Result<(), String> {
    let all = {
        let cached = shared.apps.cache.lock().map_err(err)?.clone().map(|c| c.0);
        match cached {
            Some(v) => v,
            None => apps::list(None, win::now_unix()).0,
        }
    };
    let mut seen_ids = std::collections::HashSet::new();
    let mut jobs: Vec<&apps::App> = ids
        .iter()
        .filter(|id| seen_ids.insert((*id).clone()))
        .filter_map(|id| all.iter().find(|a| &a.id == id))
        .collect();
    // Silent first, then the ones that need you; biggest first within each.
    jobs.sort_by(|a, b| (a.mode != "silent").cmp(&(b.mode != "silent")).then(b.bytes.cmp(&a.bytes)));
    let queue: Vec<JobStatus> = jobs
        .iter()
        .map(|a| JobStatus { id: a.id.clone(), name: a.name.clone(), bytes: a.bytes, mode: a.mode.into(), method: a.method.clone(), state: "queued".into(), detail: String::new(), seconds: 0 })
        .collect();
    *shared.apps.queue.lock().map_err(err)? = queue;
    let user_jobs: Vec<String> = jobs.iter().filter(|a| !a.machine).map(|a| a.id.clone()).collect();
    let machine_jobs: Vec<String> = jobs.iter().filter(|a| a.machine).map(|a| a.id.clone()).collect();

    std::thread::spawn(move || {
        let _busy = busy;
        let set = |id: &str, f: &dyn Fn(&mut JobStatus)| {
            if let Ok(mut q) = shared.apps.queue.lock() {
                if let Some(j) = q.iter_mut().find(|j| j.id == id) {
                    f(j);
                }
            }
        };
        // Per-user apps: here, and only unelevated. Any unelevated program can write an HKCU
        // uninstall command; an elevated VibeTree would run it with administrator rights.
        let elevated = win::is_elevated();
        let current = if user_jobs.is_empty() || elevated { Vec::new() } else { apps::list(None, win::now_unix()).0 };
        let cancelled = || shared.apps.cancel.load(Relaxed);
        for id in &user_jobs {
            if elevated {
                set(id, &|j| {
                    j.state = "skipped".into();
                    j.detail = ELEVATED.into();
                });
                continue;
            }
            if cancelled() {
                set(id, &|j| j.state = "cancelled".into());
                continue;
            }
            match current.iter().find(|a| &a.id == id) {
                Some(a) => {
                    set(id, &|j| j.state = "running".into());
                    let r = run_one(a, &cancelled);
                    set(id, &|j| *j = JobStatus { state: r.state.clone(), detail: r.detail.clone(), seconds: r.seconds, ..j.clone() });
                }
                None => set(id, &|j| {
                    j.state = "removed".into();
                    j.detail = "Already gone".into();
                }),
            }
        }
        // Machine-wide apps: one elevated helper for all of them.
        if !machine_jobs.is_empty() && !shared.apps.cancel.load(Relaxed) {
            'machine: {
                let mut job = match elevate::Job::new("uninstall") {
                    Ok(j) => j,
                    Err(e) => {
                        for id in &machine_jobs {
                            set(id, &|j| {
                                j.state = "skipped".into();
                                j.detail = format!("{e:#}");
                            });
                        }
                        break 'machine;
                    }
                };
                let status = job.out.join("status.json");
                if let Ok(mut c) = shared.apps.helper_cancel.lock() {
                    *c = Some(job.cancel_marker());
                }
                // A cancel that arrived before the marker path was known.
                if shared.apps.cancel.load(Relaxed) {
                    let _ = std::fs::write(job.cancel_marker(), b"1");
                }
                match job.start_with_ids("--vt-uninstall", &machine_jobs) {
                    Ok(proc) => {
                        // Each uninstaller has its own timeout in the helper; this is the backstop.
                        // It starts now, after the confirmation dialog, however long that was open.
                        let deadline = Instant::now() + (JOB_TIMEOUT + Duration::from_secs(5 * 60)) * machine_jobs.len() as u32;
                        loop {
                            let done = proc.poll(400).is_some();
                            if let Ok(s) = std::fs::read(&status) {
                                if let Ok(list) = serde_json::from_slice::<Vec<JobStatus>>(&s) {
                                    for r in list {
                                        set(&r.id, &|j| *j = JobStatus { state: r.state.clone(), detail: r.detail.clone(), seconds: r.seconds, ..j.clone() });
                                    }
                                }
                            }
                            if done {
                                let why = format!("The administrator helper stopped before finishing{}", proc.note_suffix());
                                for id in &machine_jobs {
                                    set(id, &|j| {
                                        if j.state == "queued" || j.state == "running" {
                                            j.state = "failed".into();
                                            j.detail = why.clone();
                                        }
                                    });
                                }
                                break;
                            }
                            if Instant::now() > deadline {
                                // Stops the helper before its next app, so it doesn't go on removing
                                // apps this list now shows as failed.
                                let _ = std::fs::write(job.cancel_marker(), b"1");
                                for id in &machine_jobs {
                                    set(id, &|j| {
                                        if j.state == "queued" || j.state == "running" {
                                            j.state = "failed".into();
                                            j.detail = "The administrator helper stopped responding".into();
                                        }
                                    });
                                }
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        for id in &machine_jobs {
                            set(id, &|j| {
                                j.state = "skipped".into();
                                j.detail = e.to_string();
                            });
                        }
                    }
                }
            }
        }
        if let Ok(mut c) = shared.apps.helper_cancel.lock() {
            *c = None;
        }
        if let Ok(mut q) = shared.apps.queue.lock() {
            for j in q.iter_mut().filter(|j| j.state == "queued" || j.state == "running") {
                j.state = "cancelled".into();
            }
            let count = |s: &str| q.iter().filter(|j| j.state == s).count();
            crate::applog::info(format!(
                "uninstall: {} apps, {} removed, {} still listed, {} failed, {} skipped, {} cancelled",
                q.len(),
                count("removed"),
                count("unconfirmed"),
                count("failed"),
                count("skipped"),
                count("cancelled")
            ));
            // By position, with only the error codes from the detail: names (the app's, its
            // uninstaller's) stay out of the log.
            for (k, j) in q.iter().enumerate() {
                match j.state.as_str() {
                    "failed" | "skipped" => crate::applog::warn(format!("uninstall item {} of {} {}{}", k + 1, q.len(), j.state, codes_of(&j.detail))),
                    "unconfirmed" => crate::applog::warn(format!("uninstall item {} of {} still listed after exit 0", k + 1, q.len())),
                    _ => {}
                }
            }
        }
        if let Ok(mut c) = shared.apps.cache.lock() {
            *c = None; // the list changed
        }
    });
    Ok(())
}

/// The `(code N)` and `(error N)` parts of a detail, as ` (code 1603)`, or nothing.
fn codes_of(detail: &str) -> String {
    let mut out = String::new();
    for word in ["code ", "error "] {
        let mut rest = detail;
        while let Some(i) = rest.find(word) {
            rest = &rest[i + word.len()..];
            let n: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !n.is_empty() {
                out.push_str(&format!(" ({word}{n})"));
            }
        }
    }
    out
}

struct Outcome {
    state: String,
    detail: String,
    seconds: u64,
}

/// Runs one app's uninstaller and checks the registry. `cancelled` cuts short the wait for
/// the listing to go after a clean exit.
fn run_one(a: &apps::App, cancelled: &dyn Fn() -> bool) -> Outcome {
    let t0 = std::time::Instant::now();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let code = run_and_wait(&a.command, JOB_TIMEOUT);
        let mut still = still_listed(&a.id);
        // Exit 0 with the app still listed: the uninstaller may have handed off to a process
        // outside the job (a relaunch as administrator, a helper) that is still working.
        if still && matches!(code, Ok(0)) {
            still = !gone_within(&|| still_listed(&a.id), cancelled, SETTLE, Duration::from_millis(500));
        }
        let seconds = t0.elapsed().as_secs();
        let (state, detail) = match code {
            Err(e) => ("failed", e),
            Ok(1618) if attempt < 4 => {
                // Another installation is in progress. Wait and retry.
                std::thread::sleep(std::time::Duration::from_secs(20));
                continue;
            }
            Ok(1602) | Ok(1223) => ("failed", "Cancelled in the uninstaller".into()),
            Ok(0) if still => ("unconfirmed", UNCONFIRMED.into()),
            Ok(c) if !still => ("removed", if c == 3010 || c == 1641 { "Removed · restart to finish".into() } else { String::new() }),
            Ok(1605) => ("removed", "Was already uninstalled".into()),
            Ok(c) => ("failed", format!("Uninstaller finished (code {c}) but the app is still listed")),
        };
        return Outcome { state: state.into(), detail, seconds };
    }
}

/// Whether `listed` turns false within `max`, checked every `step`. False at once when
/// `cancelled`.
fn gone_within(listed: &dyn Fn() -> bool, cancelled: &dyn Fn() -> bool, max: Duration, step: Duration) -> bool {
    let t0 = Instant::now();
    loop {
        if !listed() {
            return true;
        }
        if cancelled() || t0.elapsed() >= max {
            return false;
        }
        std::thread::sleep(step);
    }
}

fn still_listed(id: &str) -> bool {
    use winreg::enums::*;
    let (tag, key) = id.split_once('\\').unwrap_or(("", id));
    let (hive, flags) = match tag {
        "HKLM64" => (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY),
        "HKLM32" => (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY),
        _ => (HKEY_CURRENT_USER, KEY_READ),
    };
    winreg::RegKey::predef(hive).open_subkey_with_flags(format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{key}"), flags).is_ok()
}

/// The program a command line starts, as a full path. A bare name is only accepted when it
/// is a Windows tool in System32, so nothing is found through PATH or the current folder.
fn program_path(cmdline: &str) -> Result<String, String> {
    let prog = apps::program_of(cmdline);
    let b = prog.as_bytes();
    if b.len() > 3 && b[1] == b':' && b[2] == b'\\' {
        return Ok(prog);
    }
    if !prog.contains('\\') && !prog.contains('/') {
        let name = if prog.to_ascii_lowercase().ends_with(".exe") { prog.clone() } else { format!("{prog}.exe") };
        let sys = format!("{}\\{name}", win::system_dir());
        if std::path::Path::new(&sys).is_file() {
            return Ok(sys);
        }
    }
    Err(format!("The uninstall command doesn't name a full program path ({prog})"))
}

/// The first place on the way to `program` that a standard user could change, so that what
/// runs elevated might not be what was installed: the program itself, a folder it sits in
/// they can add files to (DLLs load from there), or any folder above it they can rename,
/// delete from or re-permission. Allow entries for Everyone, Authenticated Users, Users,
/// Interactive and this user count; deny entries are ignored, so this errs towards refusing.
fn user_changeable(program: &str) -> Option<String> {
    const WRITE: u32 = 0x2 | 0x4; // FILE_WRITE_DATA/ADD_FILE, FILE_APPEND_DATA/ADD_SUBDIRECTORY
    const DELETE_CHILD: u32 = 0x40;
    const DELETE: u32 = 0x1_0000;
    const OWNERSHIP: u32 = 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000; // WRITE_DAC, WRITE_OWNER, GENERIC_ALL, GENERIC_WRITE
    let mut who: Vec<String> = ["S-1-1-0", "S-1-5-11", "S-1-5-32-545", "S-1-5-4"].map(String::from).to_vec();
    who.extend(helper::current_user_sid());
    let path = std::path::Path::new(program);
    // The program, then its folder, then every folder above.
    let mut checks = vec![(path.to_path_buf(), WRITE | DELETE | OWNERSHIP)];
    let mut dir = path.parent();
    let mut first = true;
    while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) {
        checks.push((d.to_path_buf(), if first { WRITE | DELETE_CHILD | DELETE | OWNERSHIP } else { DELETE_CHILD | DELETE | OWNERSHIP }));
        first = false;
        dir = d.parent();
    }
    checks
        .into_iter()
        .find(|(p, mask)| is_reparse_link(p) || granted(p, &who) & mask != 0)
        .map(|(p, _)| p.display().to_string())
}

fn is_reparse_link(p: &std::path::Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    let Ok(m) = std::fs::symlink_metadata(p) else { return false };
    m.file_attributes() & 0x400 != 0
}

/// Rights the allow entries in `p`'s ACL give any of `who` (SID strings), plus everything when
/// one of them owns it or it has no ACL. All rights when the ACL can't be read.
fn granted(p: &std::path::Path, who: &[String]) -> u32 {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    const ALL: u32 = u32::MAX;
    let sid_str = |sid: PSID| unsafe {
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return String::new();
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        out
    };
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    let rc = unsafe { GetNamedSecurityInfoW(w.as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &mut owner, std::ptr::null_mut(), &mut dacl, std::ptr::null_mut(), &mut sd) };
    if rc != 0 {
        return ALL;
    }
    let mut rights = 0u32;
    unsafe {
        if dacl.is_null() || who.contains(&sid_str(owner)) {
            rights = ALL;
        } else {
            for i in 0..(*dacl).AceCount as u32 {
                let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
                if GetAce(dacl, i, &mut ace) == 0 {
                    continue;
                }
                let h = &*(ace as *const ACE_HEADER);
                // ACCESS_ALLOWED_ACE_TYPE, and not INHERIT_ONLY_ACE (that one applies to children only).
                if h.AceType != 0 || h.AceFlags & 0x8 != 0 {
                    continue;
                }
                let a = ace as *const ACCESS_ALLOWED_ACE;
                if who.contains(&sid_str(std::ptr::addr_of!((*a).SidStart) as PSID)) {
                    rights |= (*a).Mask;
                }
            }
        }
        LocalFree(sd as _);
    }
    rights
}

/// Runs a command line inside a job object and waits for every process in it to exit.
/// On timeout, everything in the job is stopped.
fn run_and_wait(cmdline: &str, timeout: Duration) -> Result<u32, String> {
    struct H(HANDLE);
    impl Drop for H {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    let program = program_path(cmdline)?;
    if win::is_elevated() {
        if let Some(at) = user_changeable(&program) {
            return Err(format!(
                "Not run: programs without administrator rights can change {at}, so the uninstaller could have been replaced. If you trust it, uninstall the app from Windows Settings."
            ));
        }
    }
    let app: Vec<u16> = program.encode_utf16().chain(Some(0)).collect();
    let mut cmd: Vec<u16> = apps::quote_program(cmdline).encode_utf16().chain(Some(0)).collect();
    unsafe {
        let job = H(CreateJobObjectW(std::ptr::null(), std::ptr::null()));
        if job.0.is_null() {
            return Err("couldn't create a job object".into());
        }
        // If this process dies, so does the uninstaller, instead of running on unwatched.
        let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&lim as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(app.as_ptr(), cmd.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_SUSPENDED, std::ptr::null(), std::ptr::null(), &si, &mut pi);
        if ok == 0 {
            return Err(format!("couldn't start the uninstaller (error {})", win::last_error()));
        }
        let (proc, thread) = (H(pi.hProcess), H(pi.hThread));
        let in_job = AssignProcessToJobObject(job.0, proc.0) != 0;
        ResumeThread(thread.0);
        let t0 = Instant::now();
        if in_job {
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                let q = QueryInformationJobObject(job.0, JobObjectBasicAccountingInformation, (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(), std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32, std::ptr::null_mut());
                if q == 0 || info.ActiveProcesses == 0 {
                    break;
                }
                if t0.elapsed() > timeout {
                    TerminateJobObject(job.0, 1);
                    return Err(format!("Stopped after {} minutes without finishing", timeout.as_secs() / 60));
                }
            }
        } else {
            // Couldn't track children; wait for the uninstaller itself.
            if WaitForSingleObject(proc.0, timeout.as_millis().min(u32::MAX as u128 - 1) as u32) == WAIT_TIMEOUT {
                TerminateProcess(proc.0, 1);
                return Err(format!("Stopped after {} minutes without finishing", timeout.as_secs() / 60));
            }
        }
        let mut code = 0u32;
        GetExitCodeProcess(proc.0, &mut code);
        Ok(code)
    }
}

/// `--vt-uninstall <jobs.json> <sha256> <outdir>`: elevated. Reads app ids, looks each one
/// up in the registry, runs it, and writes `<outdir>\status.json` after every change.
pub fn helper_main(args: &[String]) -> i32 {
    let Some((bytes, out, _pin)) = helper::open_job(args) else { return 2 };
    let Ok(ids) = serde_json::from_slice::<Vec<String>>(&bytes) else { return 2 };
    let cancel_file = helper::side(&out, ".cancel");
    let status_file = out.join("status.json");
    let current = apps::list(None, win::now_unix()).0;
    let mut status: Vec<JobStatus> = ids
        .iter()
        .map(|id| {
            let a = current.iter().find(|a| &a.id == id);
            JobStatus {
                id: id.clone(),
                name: a.map(|a| a.name.clone()).unwrap_or_default(),
                bytes: a.map(|a| a.bytes).unwrap_or(0),
                mode: a.map(|a| a.mode.to_string()).unwrap_or_default(),
                method: a.map(|a| a.method.clone()).unwrap_or_default(),
                state: "queued".into(),
                detail: String::new(),
                seconds: 0,
            }
        })
        .collect();
    let write = |s: &[JobStatus]| helper::write_atomic(&status_file, &serde_json::to_vec(s).unwrap_or_default());
    write(&status);
    for k in 0..status.len() {
        if cancel_file.exists() {
            status[k].state = "cancelled".into();
            continue;
        }
        let Some(a) = current.iter().find(|a| a.id == status[k].id && a.machine) else {
            status[k].state = "removed".into();
            status[k].detail = "Already gone".into();
            continue;
        };
        status[k].state = "running".into();
        write(&status);
        let o = run_one(a, &|| cancel_file.exists());
        status[k].state = o.state;
        status[k].detail = o.detail;
        status[k].seconds = o.seconds;
        write(&status);
    }
    write(&status);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_details_keep_only_codes() {
        assert_eq!(codes_of("The uninstall command doesn't name a full program path (SpotifyUninstall.exe)"), "");
        assert_eq!(codes_of("Uninstaller finished (code 1603) but the app is still listed"), " (code 1603)");
        assert_eq!(codes_of("couldn't start the uninstaller (error 740)"), " (error 740)");
    }

    #[test]
    fn system_programs_are_not_user_changeable() {
        let sys = format!("{}\\msiexec.exe", win::system_dir());
        assert_eq!(user_changeable(&sys), None);
        // A folder this user made is theirs to change.
        let d = std::env::temp_dir().join(format!("vt-unins-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("unins000.exe");
        std::fs::write(&exe, b"x").unwrap();
        assert!(user_changeable(exe.to_str().unwrap()).is_some());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn listing_is_watched_until_it_goes_or_time_runs_out() {
        use std::cell::Cell;
        let ms = Duration::from_millis;
        // Gone on the third look.
        let n = Cell::new(0);
        assert!(gone_within(&|| { n.set(n.get() + 1); n.get() < 3 }, &|| false, ms(500), ms(1)));
        assert_eq!(n.get(), 3);
        // Never goes: false once the time is up.
        let t0 = Instant::now();
        assert!(!gone_within(&|| true, &|| false, ms(30), ms(5)));
        assert!(t0.elapsed() >= ms(30));
        // A cancel ends the wait without waiting out the time.
        let t0 = Instant::now();
        assert!(!gone_within(&|| true, &|| true, Duration::from_secs(30), ms(5)));
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn programs_need_full_paths() {
        assert_eq!(program_path("\"C:\\a b\\u.exe\" /S").unwrap(), "C:\\a b\\u.exe");
        assert!(program_path("msiexec.exe /x {X}").unwrap().to_ascii_lowercase().ends_with("system32\\msiexec.exe"));
        assert!(program_path("evil.exe /S").is_err());
        assert!(program_path("sub\\u.exe").is_err());
    }
}
