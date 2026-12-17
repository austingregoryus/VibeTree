//! Elevated helper modes of the exe. Each takes a fixed set of arguments and does one job.
//!
//! `--vt-fast-scan <LETTER> <outdir>`
//!     Reads the volume's file table and writes `<outdir>\scan.vts`. Writes
//!     `<outdir>\progress` ("records total") while running, `<outdir>\error` on failure,
//!     and stops if `<outdir>.cancel` appears. Exits 0 on success, 1 when the scan failed
//!     and `error` says why, 2 on bad arguments or when the folder can't be created, and 3
//!     when the scan failed and `error` couldn't be written.
//!
//! `--vt-uninstall <jobs.json> <sha256> <outdir>` / `--vt-clean <jobs.json> <sha256> <outdir>` /
//! `--vt-reg <jobs.json> <sha256> <outdir>`
//!     Read app, rule or registry entry ids (never commands or paths), refuse the job file unless its hash
//!     matches the one on the command line, and write `<outdir>\status.json`.
//!     `<outdir>.cancel` asks an uninstall batch to stop after the current app.
//!
//! `--vt-broker <name> <secret> <app pid>`
//!     Started once per session through UAC (see `elevate.rs`). Listens on
//!     `\\.\pipe\<name>` and, for a request carrying `<secret>` from process `<app pid>`,
//!     starts one of the modes above (which inherit its rights, so no further UAC
//!     prompt) and replies `ok`, then `note <text>` with anything the mode printed to
//!     stderr (one line), then `exit <code>` when it ends. Output folders must sit
//!     directly in `<LocalAppData>\VibeTree\tmp`. Cleanup, uninstall and registry jobs first need a Yes
//!     in a dialog the broker shows, listing what the job names; `err declined` otherwise.
//!     Exits when the app does.
//!
//! The helper only writes inside `<outdir>`, which it creates itself with an ACL that lets
//! the user read and delete but not create or change anything. It then holds every folder
//! from the drive root down to it open, and refuses if any is a junction or link. So the
//! unelevated side can't plant links there to steer the helper's writes, and can't swap the
//! job file after the UAC prompt: the hash on the command line can't be changed once the
//! process starts.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use vt_core::{mft, snapshot, Progress};

pub fn dispatch(args: &[String]) -> Option<i32> {
    let run: fn(&[String]) -> i32 = match args.get(1).map(String::as_str) {
        Some("--vt-fast-scan") => fast_scan,
        Some("--vt-uninstall") => crate::uninstall::helper_main,
        Some("--vt-clean") => crate::cleanup_cmds::helper_main,
        Some("--vt-reg") => crate::tidy_cmds::helper_main,
        Some("--vt-broker") => broker,
        _ => return None,
    };
    safe_environment();
    Some(run(args))
}

/// The helpers run elevated but start with the user's environment, which any program running
/// as the user can change (`HKCU\Environment`). The tools they start (DISM, pnputil,
/// PowerShell, uninstallers) would use the user's TEMP for files they then load as admin,
/// search the user's PATH for DLLs, load PowerShell modules from the user's folders, or load a
/// .NET profiler DLL the variables name. So before anything starts: TEMP and TMP point at an
/// admin-only folder, PATH and PSModulePath hold only Windows' folders, the folder variables
/// come from Windows, and the .NET loader variables go.
fn safe_environment() {
    use vt_core::win;
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86};
    let (windir, sys) = (win::windows_dir(), win::system_dir());
    let temp = crate::elevate::admin_dir()
        .ok()
        .map(|d| d.join("temp"))
        .filter(|t| std::fs::create_dir_all(t).is_ok())
        .map(|t| t.display().to_string())
        .unwrap_or_else(|| {
            // Windows 11's admin-only temp folder, else the system one.
            let st = format!("{windir}\\SystemTemp");
            if Path::new(&st).is_dir() {
                st
            } else {
                format!("{windir}\\Temp")
            }
        });
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().to_ascii_uppercase();
        if ["COR_", "CORECLR_", "COMPLUS_", "DOTNET_"].iter().any(|p| k.starts_with(p)) || k == "__COMPAT_LAYER" || k == "PSMODULEANALYSISCACHEPATH" {
            std::env::remove_var(&k);
        }
    }
    let pf = win::known_folder(&FOLDERID_ProgramFiles).unwrap_or_else(|| format!("{}\\Program Files", &windir[..2]));
    let mut set = vec![
        ("TEMP", temp.clone()),
        ("TMP", temp),
        ("PATH", format!("{sys};{windir};{sys}\\Wbem;{sys}\\WindowsPowerShell\\v1.0\\")),
        ("PSModulePath", format!("{pf}\\WindowsPowerShell\\Modules;{sys}\\WindowsPowerShell\\v1.0\\Modules")),
        ("SystemRoot", windir.clone()),
        ("windir", windir.clone()),
        ("SystemDrive", windir[..2].to_string()),
        ("ComSpec", format!("{sys}\\cmd.exe")),
        ("ProgramFiles", pf.clone()),
        ("ProgramW6432", pf),
    ];
    if let Some(pd) = win::known_folder(&FOLDERID_ProgramData) {
        set.push(("ProgramData", pd.clone()));
        set.push(("ALLUSERSPROFILE", pd));
    }
    if let Some(x86) = win::known_folder(&FOLDERID_ProgramFilesX86) {
        set.push(("ProgramFiles(x86)", x86));
    }
    for (k, v) in set {
        std::env::set_var(k, v);
    }
}

pub fn side(out: &Path, ext: &str) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

/// For `--vt-uninstall` and `--vt-clean`: the job file's bytes if their hash matches,
/// and the freshly created output folder with the handles that pin it (see
/// [`create_private_dir`]).
pub fn open_job(args: &[String]) -> Option<(Vec<u8>, PathBuf, Vec<vt_core::win::Handle>)> {
    let (jobfile, hash, out) = (args.get(2)?, args.get(3)?, args.get(4)?);
    let bytes = std::fs::read(jobfile).map_err(|e| eprintln!("can't read {jobfile}: {e}")).ok()?;
    if !sha256_hex(&bytes).eq_ignore_ascii_case(hash) {
        eprintln!("{jobfile} doesn't match its hash");
        return None;
    }
    let out = PathBuf::from(out);
    let pin = create_private_dir(&out).map_err(|e| eprintln!("{e}")).ok()?;
    Some((bytes, out, pin))
}

fn fast_scan(args: &[String]) -> i32 {
    let (Some(letter), Some(out)) = (args.get(2), args.get(3)) else { return 2 };
    let letter = letter.chars().next().unwrap_or('?').to_ascii_uppercase();
    if !letter.is_ascii_uppercase() {
        return 2;
    }
    let out = PathBuf::from(out);
    let _pin = match create_private_dir(&out) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let progress = Arc::new(Progress::default());
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ticker = {
        let (p, d, out) = (progress.clone(), done.clone(), out.clone());
        std::thread::spawn(move || {
            let prog = out.join("progress");
            let cancel = side(&out, ".cancel");
            while !d.load(Relaxed) {
                write_atomic(&prog, format!("{} {}", p.records.load(Relaxed), p.records_total.load(Relaxed)).as_bytes());
                if cancel.exists() {
                    p.cancel.store(true, Relaxed);
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        })
    };
    // Stops the ticker even if the scan panics.
    struct Stop(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }
    let stop = Stop(done);
    // Written in place, not through a rename: the app reads it only after this exits 0.
    let result = mft::scan_volume(letter, &progress)
        .and_then(|t| snapshot::write(&t, std::fs::File::create(out.join("scan.vts"))?));
    drop(stop);
    let _ = ticker.join();
    let _ = std::fs::remove_file(out.join("progress"));
    match result {
        Ok(()) => 0,
        // 3 tells the app the reason couldn't be written down.
        Err(e) => {
            if write_atomic(&out.join("error"), format!("{e:#}").as_bytes()) {
                1
            } else {
                3
            }
        }
    }
}

fn broker(args: &[String]) -> i32 {
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};

    let (Some(name), Some(secret), Some(pid)) = (args.get(2), args.get(3), args.get(4).and_then(|p| p.parse::<u32>().ok())) else { return 2 };
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    if !name.strip_prefix("vibetree-").is_some_and(|h| hex(h, 32)) || !hex(secret, 64) {
        return 2;
    }
    let Ok(me) = std::env::current_exe() else { return 2 };
    // Serve only the app that started this, and stop when it does.
    let Some(app) = vt_core::win::Handle::valid(unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }) else { return 2 };
    if !crate::elevate::same_exe(pid, &me) {
        return 2;
    }
    // Kept open for the life of the process; a raw value so the thread can take it.
    let app = std::mem::ManuallyDrop::new(app).0 as usize;
    std::thread::spawn(move || {
        unsafe { WaitForSingleObject(app as _, INFINITE) };
        std::process::exit(0);
    });

    // The user may only read and write; creating instances of the pipe (which would let
    // another process answer in its place) is left to SYSTEM and Administrators.
    let Some(sid) = current_user_sid() else { return 2 };
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x100083;;;{sid})");
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let mut sd = std::ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w(&sddl).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return 2;
    }
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
    let path = w(&format!(r"\\.\pipe\{name}"));
    let Some(tmp) = session_tmp() else { return 2 };
    let session = Arc::new(Session { secret: secret.clone(), me, app: pid, tmp });
    let mut first = FILE_FLAG_FIRST_PIPE_INSTANCE;
    loop {
        let h = unsafe {
            CreateNamedPipeW(path.as_ptr(), PIPE_ACCESS_DUPLEX | first, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 4096, 4096, 0, &sa)
        };
        if h == INVALID_HANDLE_VALUE {
            // The first instance failing means something else holds the name.
            return 3;
        }
        first = 0;
        let pipe = unsafe { <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(h as _) };
        if unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } == 0 && vt_core::win::last_error() != ERROR_PIPE_CONNECTED {
            continue;
        }
        let session = session.clone();
        std::thread::spawn(move || serve(pipe, &session));
    }
}

/// What the broker knows about its session, all fixed when it starts.
struct Session {
    secret: String,
    me: PathBuf,
    /// The app that started the broker. The broker holds a handle to it, so the pid can't be
    /// reused by another process while the broker runs.
    app: u32,
    /// The only folder job files and output folders may sit in.
    tmp: PathBuf,
}

/// `<LocalAppData>\VibeTree\tmp`, found through Windows rather than `%LOCALAPPDATA%`. The
/// app's [`crate::elevate::data_dir`] resolves the same folder.
pub fn session_tmp() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    Some(PathBuf::from(vt_core::win::known_folder(&FOLDERID_LocalAppData)?).join("VibeTree").join("tmp"))
}

/// One request on the broker's pipe: check who's asking and what, start the job, report.
fn serve(pipe: std::fs::File, s: &Session) {
    use std::io::{BufRead, Read, Write};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
    #[derive(serde::Deserialize)]
    struct Request {
        secret: String,
        args: Vec<String>,
    }
    let mut pid = 0u32;
    // Only the app process itself, not any other copy of this exe.
    if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as _, &mut pid) } == 0 || pid != s.app {
        return;
    }
    let Ok(read_half) = pipe.try_clone() else { return };
    let mut line = String::new();
    if std::io::BufReader::new(read_half.take(64 * 1024)).read_line(&mut line).is_err() {
        return;
    }
    let mut out = pipe;
    let req: Option<Request> = serde_json::from_str(&line).ok();
    let Some(req) = req.filter(|r| r.secret == s.secret) else {
        let _ = out.write_all(b"err refused\n");
        return;
    };
    if !allowed(&req.args, &s.tmp) {
        let _ = out.write_all(b"err not a helper job\n");
        return;
    }
    if !confirmed(&req.args) {
        let _ = out.write_all(b"err declined\n");
        return;
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let child = std::process::Command::new(&s.me)
        .args(&req.args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn();
    match child {
        Ok(mut child) => {
            let _ = out.write_all(b"ok\n");
            let (code, note) = wait_with_note(&mut child);
            if !note.is_empty() {
                let _ = out.write_all(format!("note {note}\n").as_bytes());
            }
            let _ = out.write_all(format!("exit {code}\n").as_bytes());
        }
        Err(e) => {
            let _ = out.write_all(format!("err {e}\n").as_bytes());
        }
    }
}

/// What a helper mode printed to stderr until it exited, as one line of at most 4 KiB.
pub fn read_note(r: impl std::io::Read) -> String {
    use std::io::Read;
    let mut b = Vec::new();
    let _ = r.take(4096).read_to_end(&mut b);
    String::from_utf8_lossy(&b).split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | ")
}

/// The only jobs the broker runs: the helper modes, with arguments of the right shape.
/// The output folder must be a plain name directly inside `tmp`, and a job file must be the
/// one beside it (`<out>.json`). Whether `tmp` really is that folder, with no junction
/// along the way, the mode checks when it creates the output folder.
fn allowed(a: &[String], tmp: &Path) -> bool {
    let in_tmp = |p: &str| {
        let p = Path::new(p);
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let plain = !name.is_empty() && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
        plain && p.parent().is_some_and(|d| d.as_os_str().eq_ignore_ascii_case(tmp.as_os_str()))
    };
    let hash_ok = |h: &str| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit());
    match a {
        [v, letter, out] if v == "--vt-fast-scan" => letter.len() == 1 && letter.bytes().all(|b| b.is_ascii_alphabetic()) && in_tmp(out),
        [v, job, hash, out] if v == "--vt-clean" || v == "--vt-uninstall" || v == "--vt-reg" => in_tmp(out) && job.eq_ignore_ascii_case(&format!("{out}.json")) && hash_ok(hash),
        _ => false,
    }
}

/// For jobs that change the system (cleanup, uninstall, registry fixes), asks the user in a dialog the
/// broker shows itself, listing what the job file names. A fast scan only reads, so it runs
/// without asking. Programs running as the user can't press the buttons: Windows doesn't
/// let a standard process send input to an administrator's window.
fn confirmed(a: &[String]) -> bool {
    let [verb, job, hash, _out] = a else { return true };
    if verb != "--vt-clean" && verb != "--vt-uninstall" && verb != "--vt-reg" {
        return true;
    }
    let Ok(bytes) = std::fs::read(job) else { return false };
    if !sha256_hex(&bytes).eq_ignore_ascii_case(hash) {
        return false;
    }
    let Ok(ids) = serde_json::from_slice::<Vec<String>>(&bytes) else { return false };
    let (intro, names): (&str, Vec<String>) = if verb == "--vt-uninstall" {
        let apps = vt_core::apps::list(None, vt_core::win::now_unix()).0;
        let names = ids.iter().filter_map(|id| apps.iter().find(|a| &a.id == id && a.machine)).map(|a| a.name.clone()).collect();
        ("uninstall these programs for all users", names)
    } else if verb == "--vt-reg" {
        let base = vt_core::regcheck::Base::system();
        ("remove these registry entries for all users (a backup of each was saved first)", ids.iter().filter_map(|id| vt_core::regcheck::describe(&base, id)).collect())
    } else {
        ("run these cleanups", ids.iter().filter_map(|id| vt_core::cleanup::rule_name(id)).map(String::from).collect())
    };
    if names.is_empty() {
        // Nothing the helper would act on; it reports each id as skipped.
        return true;
    }
    let mut list: Vec<String> = names.iter().take(15).map(|n| format!("    \u{2022} {n}")).collect();
    if names.len() > 15 {
        list.push(format!("    and {} more", names.len() - 15));
    }
    let text = format!(
        "VibeTree is about to {intro} with administrator rights:\n\n{}\n\nIf you didn't just ask VibeTree to do this, choose No.",
        list.join("\n")
    );
    ask(&text)
}

/// A Yes/No dialog, No by default. Returns whether the user chose Yes.
fn ask(text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO};
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let flags = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST;
    unsafe { MessageBoxW(std::ptr::null_mut(), w(text).as_ptr(), w("VibeTree administrator action").as_ptr(), flags) == IDYES }
}

/// Writes through a temporary file and a rename, so readers never see half a file.
/// If the rename fails, writes in place instead (the readers skip a file they can't parse)
/// and notes why in `rename-error` beside it. Returns whether the file is in place.
pub fn write_atomic(p: &Path, bytes: &[u8]) -> bool {
    let tmp = side(p, ".tmp");
    if std::fs::write(&tmp, bytes).is_err() {
        return false;
    }
    match std::fs::rename(&tmp, p) {
        Ok(()) => true,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if let Some(dir) = p.parent() {
                let _ = std::fs::write(dir.join("rename-error"), format!("{}: {e}", p.display()));
            }
            std::fs::write(p, bytes).is_ok()
        }
    }
}

/// SHA-256 of `bytes` as lowercase hex, through Windows' own crypto provider.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, bytes.as_ptr(), bytes.len() as u32, out.as_mut_ptr(), 32) };
    if st != 0 {
        return String::new();
    }
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// Creates `dir` (it must not exist yet) so that only SYSTEM and Administrators can create or
/// change files in it, and the current user can read and delete. Fails if it already exists.
///
/// Walks down from the drive root one folder at a time, opening each by name relative to the
/// handle of the one above it, never following a link at that name, and refuses if any is a
/// junction or symlink. Every folder stays open without delete sharing. `dir` is created the
/// same way, relative to its held parent, so no path string is ever resolved again and it
/// can't land anywhere else. Keep the returned handles for as long as the mode writes there:
/// while they are open, none of those folders can be renamed or replaced.
///
/// This checks for links rather than comparing the folder's final path with `dir`: Windows
/// legitimately redirects AppData for processes in an app package (to `…\Packages\<name>\
/// LocalCache`), which changes the final path without any link the user could have planted.
fn create_private_dir(dir: &Path) -> std::io::Result<Vec<vt_core::win::Handle>> {
    use std::path::Component;
    let stated = dir.to_string_lossy();
    let fail = |why: String| Err(std::io::Error::other(why));
    let (Some(parent), Some(leaf)) = (dir.parent(), dir.file_name()) else { return fail(format!("{stated} has no parent folder")) };
    let mut pins: Vec<vt_core::win::Handle> = Vec::new();
    let mut at = PathBuf::new();
    for c in parent.components() {
        at.push(c);
        match c {
            Component::Prefix(_) => continue,
            // The volume's root folder can't be a link; everything below is opened through it.
            Component::RootDir => match vt_core::walk::open_pinned(&vt_core::win::long_path(&at.to_string_lossy())) {
                Some((h, false)) => pins.push(h),
                _ => return fail(format!("can't open {} (error {})", at.display(), vt_core::win::last_error())),
            },
            Component::Normal(name) => {
                let Some(above) = pins.last() else { return fail(format!("{stated} isn't a full path")) };
                let h = dir_at(above, name, None).map_err(|e| std::io::Error::other(format!("can't open {}: {e}", at.display())))?;
                match vt_core::walk::link_state(&h) {
                    Some((true, false)) => pins.push(h),
                    Some((_, true)) => return fail(format!("{} is a junction or link", at.display())),
                    _ => return fail(format!("{} isn't a folder", at.display())),
                }
            }
            _ => return fail(format!("{stated} isn't a plain path")),
        }
    }
    let Some(above) = pins.last() else { return fail(format!("{stated} isn't a full path")) };
    let h = dir_at(above, leaf, Some(&private_sd()?)).map_err(|e| std::io::Error::other(format!("can't create {stated}: {e}")))?;
    pins.push(h);
    // Each held folder was opened with write sharing, so while one was empty it could have
    // been made into a junction. Now each holds the next, so none can be; check none was.
    // (If one was, `dir` is left in place: it is empty, and the user may delete it.)
    if pins.iter().any(|h| vt_core::walk::link_state(h) != Some((true, false))) {
        return fail(format!("a folder above {stated} became a junction or link"));
    }
    Ok(pins)
}

/// The private folder's security descriptor (see [`create_private_dir`]), freed on drop.
struct PrivateSd(*mut core::ffi::c_void);

impl Drop for PrivateSd {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.0 as _) };
    }
}

fn private_sd() -> std::io::Result<PrivateSd> {
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    let sid = current_user_sid().ok_or_else(std::io::Error::last_os_error)?;
    // Protected DACL. 0x1300e9 = read, list, traverse, delete, delete child. The OWNER RIGHTS
    // entry stops an owner from using its implicit right to rewrite the DACL.
    let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1300e9;;;{sid})(A;;0x1300e9;;;OW)");
    let w: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut sd = std::ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(PrivateSd(sd))
}

/// Opens folder `name` inside the folder `parent` is open on, or with `create`, creates it
/// there with that security descriptor (failing if it exists). Never follows a link at
/// `name`. The handle is opened like [`vt_core::walk::open_pinned`] opens folders: list and
/// read attributes, shared for read and write but not delete.
fn dir_at(parent: &vt_core::win::Handle, name: &std::ffi::OsStr, create: Option<&PrivateSd>) -> std::io::Result<vt_core::win::Handle> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{NtCreateFile, FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT};
    use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, OBJ_CASE_INSENSITIVE, UNICODE_STRING};
    use windows_sys::Win32::Storage::FileSystem::{FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE};
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    let mut wname: Vec<u16> = name.encode_wide().collect();
    if wname.is_empty() || wname.contains(&(b'\\' as u16)) {
        return Err(std::io::Error::other("not a single folder name"));
    }
    let bytes = (wname.len() * 2) as u16;
    let us = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: wname.as_mut_ptr() };
    let oa = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.0,
        ObjectName: &us,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: create.map_or(std::ptr::null(), |sd| sd.0 as _),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut h = std::ptr::null_mut();
    let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    let st = unsafe {
        NtCreateFile(
            &mut h,
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &oa,
            &mut iosb,
            std::ptr::null(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            if create.is_some() { FILE_CREATE } else { FILE_OPEN },
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            std::ptr::null(),
            0,
        )
    };
    if st < 0 {
        return Err(std::io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(st) } as i32));
    }
    Ok(vt_core::win::Handle(h))
}

/// Waits for a helper mode started with a piped stderr and returns its exit code and what it
/// printed there (see [`read_note`]). Stderr is read on its own thread and given up on two
/// seconds after the exit, in case a tool the mode started still holds the pipe open.
pub fn wait_with_note(child: &mut std::process::Child) -> (u32, String) {
    let rx = child.stderr.take().map(|e| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_note(e));
        });
        rx
    });
    let code = child.wait().ok().and_then(|s| s.code()).map(|c| c as u32).unwrap_or(crate::elevate::LOST);
    let note = rx.and_then(|rx| rx.recv_timeout(std::time::Duration::from_secs(2)).ok()).unwrap_or_default();
    (code, note)
}

/// The SID of the user this process runs as, like `S-1-5-21-…`.
pub fn current_user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let _g = vt_core::win::Handle(tok);
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        if GetTokenInformation(tok, TokenUser, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len) == 0 {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_runs_only_helper_jobs() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let tmp = Path::new(r"C:\Users\me\AppData\Local\VibeTree\tmp");
        let ok = |a: &[&str]| allowed(&v(a), tmp);
        let h = "ab".repeat(32);
        let out = r"C:\Users\me\AppData\Local\VibeTree\tmp\clean-1-2-0";
        let job = format!("{out}.json");
        assert!(ok(&["--vt-fast-scan", "C", r"C:\Users\me\AppData\Local\VibeTree\tmp\fast-C-1-2-0"]));
        assert!(ok(&["--vt-clean", &job, &h, out]));
        assert!(ok(&["--vt-uninstall", &job, &h, out]));
        assert!(ok(&["--vt-reg", &job, &h, out]));
        assert!(ok(&["--vt-clean", &job.to_uppercase(), &h, &out.to_uppercase()]), "case doesn't matter");
        assert!(!ok(&["--vt-broker", "vibetree-x", &h, "1"]), "not a job");
        assert!(!ok(&["--vt-fast-scan", "CD", out]), "one letter");
        assert!(!ok(&["--vt-fast-scan", "C", r"C:\Windows\System32\x"]), "outside tmp");
        assert!(!ok(&["--vt-fast-scan", "C", r"C:\Users\me\AppData\Local\VibeTree\tmp\a\b"]), "directly in tmp");
        assert!(!ok(&["--vt-fast-scan", "C", r"C:\Users\me\AppData\Local\VibeTree\tmp\..\..\x"]), "no dot-dot");
        assert!(!ok(&["--vt-fast-scan", "C", r"C:\Users\me\AppData\Local\VibeTree\tmp\.."]), "no dot-dot");
        assert!(!ok(&["--vt-fast-scan", "C", r"\server\share\x"]), "local paths only");
        assert!(!ok(&["--vt-fast-scan", "C", "relative"]));
        assert!(!ok(&["--vt-clean", r"C:\Users\me\AppData\Local\VibeTree\tmp\other.json", &h, out]), "job beside out");
        assert!(!ok(&["--vt-clean", &job, "abc", out]), "bad hash");
        assert!(!ok(&["--vt-clean", &format!("{out} x.json"), &h, &format!("{out} x")]), "plain names");
        assert!(!ok(&["--vt-fast-scan", "C", out, "extra"]), "exact shape");
    }

    #[test]
    fn hashes() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn private_dir_is_read_only_for_the_user() {
        let d = std::env::temp_dir().join(format!("vt-priv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        create_private_dir(&d).unwrap();
        assert!(create_private_dir(&d).is_err(), "must not reuse an existing folder");
        // Unelevated, the creator can't write into it. (Elevated test runs can.)
        if !vt_core::win::is_elevated() {
            assert!(std::fs::write(d.join("planted"), b"x").is_err());
        }
        std::fs::remove_dir(&d).unwrap();
    }

    #[test]
    fn private_dir_refuses_a_junction_on_the_way() {
        let base = std::env::temp_dir().join(format!("vt-junction-{}", std::process::id()));
        let (real, link) = (base.join("real"), base.join("link"));
        std::fs::create_dir_all(&real).unwrap();
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
        assert!(made.status.success(), "couldn't make a junction");
        let Err(e) = create_private_dir(&link.join("out")) else { panic!("went through the junction") };
        assert!(e.to_string().contains("is a junction or link"), "{e}");
        assert!(!real.join("out").exists(), "nothing created through the junction");
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
