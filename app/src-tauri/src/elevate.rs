//! Running helper jobs with administrator rights, once-per-session approval.
//!
//! The UI runs as a standard user. Work that needs admin runs in a copy of this exe with a
//! fixed verb (`--vt-fast-scan`, `--vt-clean`, `--vt-uninstall`, `--vt-reg`) that reports through files
//! in an output folder it creates; see `helper.rs`.
//!
//! Those copies are started by the session's broker (`--vt-broker`): a hidden elevated copy
//! of this exe, started through UAC the first time a job needs it and kept until the app
//! exits. So the user approves once per session. The broker listens on a named pipe with a
//! random name, answers only the app process that started it and only with the secret it
//! was started with, and runs nothing but those verbs, with output folders in the
//! session's `tmp` folder. Cleanup, uninstall and registry jobs also need a Yes in a dialog the broker
//! shows itself, naming what they will do. It never runs the UI:
//! WebView2 always runs its browser unelevated, so an elevated UI could be steered by
//! anything running as the user.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessId, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

/// Exit code reported when the broker or its connection went away mid-job.
pub const LOST: u32 = u32::MAX;

/// A process started through UAC.
struct Elevated(HANDLE);

unsafe impl Send for Elevated {}

impl Drop for Elevated {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl Elevated {
    /// Starts `this exe <params>` through UAC, hidden. Errors if the user declines.
    fn start(params: &str) -> anyhow::Result<Elevated> {
        let exe = std::env::current_exe()?;
        let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let file = w(&exe.to_string_lossy());
        let verb = w("runas");
        let par = w(params);
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = par.as_ptr();
        // A release build has no console to hide. Windows applies this flag to the process's
        // first window, which would be the broker's confirmation dialog, so it must not hide.
        info.nShow = if cfg!(debug_assertions) { SW_HIDE } else { SW_SHOWNORMAL };
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok == 0 || info.hProcess.is_null() {
            let e = vt_core::win::last_error();
            if e == 1223 {
                anyhow::bail!("Administrator approval was declined.");
            }
            anyhow::bail!("Couldn't start the administrator helper (error {e}).");
        }
        Ok(Elevated(info.hProcess))
    }

    /// `None` while running, else the exit code.
    fn poll(&self, wait_ms: u32) -> Option<u32> {
        if unsafe { WaitForSingleObject(self.0, wait_ms) } == WAIT_TIMEOUT {
            return None;
        }
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(self.0, &mut code) };
        Some(code)
    }
}

/// The session's broker, once started: its pipe name, secret and process.
struct Broker {
    pipe: String,
    secret: String,
    proc: Elevated,
}

static BROKER: Mutex<Option<Broker>> = Mutex::new(None);

/// The running broker's pipe name, secret and process id, starting it through UAC if there
/// is none. Holding the lock across the prompt means two jobs at once ask only once.
fn broker() -> anyhow::Result<(String, String, u32)> {
    let mut g = BROKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(b) = g.as_ref() {
        if b.proc.poll(0).is_none() {
            return Ok((b.pipe.clone(), b.secret.clone(), unsafe { GetProcessId(b.proc.0) }));
        }
    }
    let pipe = format!("vibetree-{}", random_hex(16)?);
    let secret = random_hex(32)?;
    let proc = Elevated::start(&format!("--vt-broker {pipe} {secret} {}", std::process::id()))?;
    let pid = unsafe { GetProcessId(proc.0) };
    *g = Some(Broker { pipe: pipe.clone(), secret: secret.clone(), proc });
    Ok((pipe, secret, pid))
}

fn broker_alive() -> bool {
    BROKER.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|b| b.proc.poll(0).is_none())
}

/// A helper job the broker started.
pub struct Running {
    /// The helper mode, like `fast-scan`, for the log.
    label: String,
    done: Mutex<Option<(u32, String)>>,
    rx: mpsc::Receiver<(u32, String)>,
}

impl Running {
    /// `None` while running, else the exit code ([`LOST`] if the broker went away).
    pub fn poll(&self, wait_ms: u32) -> Option<u32> {
        let mut d = self.done.lock().unwrap_or_else(|e| e.into_inner());
        if d.is_none() {
            *d = match self.rx.recv_timeout(Duration::from_millis(wait_ms as u64)) {
                Ok(r) => Some(r),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => Some((LOST, String::new())),
            };
            if let Some((code, note)) = d.as_ref().filter(|(code, note)| *code != 0 || !note.is_empty()) {
                let code = if *code == LOST { "lost its connection".to_string() } else { format!("exited {code}") };
                let note = if note.is_empty() { String::new() } else { format!(": {note}") };
                crate::applog::warn(format!("admin helper {} {code}{note}", self.label));
            }
        }
        d.as_ref().map(|r| r.0)
    }

    /// Once finished, whatever the helper printed to stderr (why it failed, usually).
    pub fn note(&self) -> String {
        self.done.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| r.1.clone()).unwrap_or_default()
    }

    /// The note, as ` (…)` to append to a message, or nothing.
    pub fn note_suffix(&self) -> String {
        let n = self.note();
        if n.is_empty() { n } else { format!(" ({n})") }
    }
}

/// Runs `this exe <args>` with administrator rights through the session's broker.
/// A UI that is already elevated runs it directly instead: its job folders are under
/// [`admin_dir`], which the broker doesn't accept.
pub fn run_helper(args: &[String]) -> anyhow::Result<Running> {
    if vt_core::win::is_elevated() {
        return run_direct(args);
    }
    let (pipe, secret, broker_pid) = broker()?;
    let mut conn = connect(&pipe)?;
    // Lets the broker's confirmation dialog come to the front.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(broker_pid) };
    let mut line = serde_json::to_vec(&serde_json::json!({ "secret": secret, "args": args }))?;
    line.push(b'\n');
    conn.write_all(&line)?;
    // The reply comes once the broker has the user's answer, so it can take as long as the
    // confirmation dialog stays open; a job without one should answer at once. Read on its own
    // thread so a broker that never answers can't hold the caller (and its busy flag) forever.
    let limit = if needs_confirmation(args) { Duration::from_secs(30 * 60) } else { Duration::from_secs(60) };
    let (reply_tx, reply_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(conn);
        let mut reply = String::new();
        let r = reader.read_line(&mut reply).map(|_| reply);
        let _ = reply_tx.send(r.map(|reply| (reply, reader)));
    });
    let deadline = Instant::now() + limit;
    let (reply, mut reader) = loop {
        match reply_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(r) => break r?,
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("The administrator helper stopped."),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !broker_alive() {
                    anyhow::bail!("The administrator helper stopped.");
                }
                if Instant::now() > deadline {
                    anyhow::bail!("The administrator helper didn't answer.");
                }
            }
        }
    };
    match reply.trim_end() {
        "ok" => {}
        "err declined" => anyhow::bail!("You chose No in the administrator confirmation."),
        r => anyhow::bail!("The administrator helper refused the job ({}).", r.strip_prefix("err ").unwrap_or(r)),
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut note = String::new();
        let code = loop {
            let mut l = String::new();
            match reader.read_line(&mut l) {
                Ok(n) if n > 0 => {}
                _ => break LOST,
            }
            let l = l.trim_end();
            if let Some(n) = l.strip_prefix("note ") {
                note = n.to_string();
            } else {
                break l.strip_prefix("exit ").and_then(|c| c.parse().ok()).unwrap_or(LOST);
            }
        };
        let _ = tx.send((code, note));
    });
    Ok(Running { label: label(args), done: Mutex::new(None), rx })
}

/// Whether the broker asks the user before running this job.
fn needs_confirmation(args: &[String]) -> bool {
    matches!(args.first().map(String::as_str), Some("--vt-clean" | "--vt-uninstall" | "--vt-reg"))
}

/// `--vt-fast-scan` as `fast-scan`.
fn label(args: &[String]) -> String {
    args.first().map(|a| a.trim_start_matches("--vt-").to_string()).unwrap_or_default()
}

fn run_direct(args: &[String]) -> anyhow::Result<Running> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::helper::wait_with_note(&mut child));
    });
    Ok(Running { label: label(args), done: Mutex::new(None), rx })
}

/// Opens the broker's pipe, waiting for it to come up, and checks the other end is this exe.
fn connect(pipe: &str) -> anyhow::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_READ_DATA, FILE_WRITE_DATA, SYNCHRONIZE};
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let path = format!(r"\\.\pipe\{pipe}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // Exactly read and write: the pipe grants the user nothing more.
        match std::fs::OpenOptions::new().access_mode(FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE).open(&path) {
            Ok(f) => {
                let mut pid = 0u32;
                let me = std::env::current_exe()?;
                if unsafe { GetNamedPipeServerProcessId(f.as_raw_handle() as HANDLE, &mut pid) } == 0 || !same_exe(pid, &me) {
                    anyhow::bail!("Something other than VibeTree answered on the administrator helper's pipe.");
                }
                return Ok(f);
            }
            // Not created yet, or every instance busy for a moment.
            Err(e) if matches!(e.raw_os_error(), Some(2 | 231)) => {
                if !broker_alive() {
                    anyhow::bail!("The administrator helper stopped.");
                }
                if Instant::now() > deadline {
                    anyhow::bail!("The administrator helper didn't answer.");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            // The pipe only lets in the account the broker runs as. A standard user who typed
            // another account's administrator password at the prompt is a different account.
            Err(e) if e.raw_os_error() == Some(5) => anyhow::bail!(
                "The administrator helper runs as the account whose password was entered, which isn't this one. To use administrator features from a standard account, start VibeTree with “Run as administrator”."
            ),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Whether process `pid` runs the exe at `me`.
pub fn same_exe(pid: u32, me: &Path) -> bool {
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    let Some(h) = vt_core::win::Handle::valid(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }) else { return false };
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) } == 0 {
        return false;
    }
    let theirs = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
    match (std::fs::canonicalize(theirs), std::fs::canonicalize(me)) {
        (Ok(a), Ok(b)) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        _ => false,
    }
}

/// `n` random bytes as hex, from Windows' own generator.
fn random_hex(n: usize) -> anyhow::Result<String> {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut b = vec![0u8; n];
    anyhow::ensure!(unsafe { BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), n as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) } == 0, "no random numbers");
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// `<LocalAppData>\VibeTree\<sub>`, created on demand. The folder comes from Windows, not
/// `%LOCALAPPDATA%`, so it matches the `tmp` folder the broker accepts jobs in.
pub fn data_dir(sub: &str) -> PathBuf {
    let d = app_dir().join(sub);
    let _ = std::fs::create_dir_all(&d);
    d
}

/// `<LocalAppData>\VibeTree` itself, created on demand.
pub fn app_dir() -> PathBuf {
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    let base = vt_core::win::known_folder(&FOLDERID_LocalAppData).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let d = base.join("VibeTree");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Where an elevated UI (started with "Run as administrator") keeps its helper job folders:
/// `%ProgramData%\VibeTree`, which only SYSTEM and Administrators can change. Nothing under
/// `%LOCALAPPDATA%` is safe for an elevated process: the standard user, or anything running
/// as them, can swap a link in there and steer the elevated process's writes and deletes.
/// If someone else made that folder first, `VibeTree.1`, `.2`, … are tried instead.
pub fn admin_dir() -> anyhow::Result<PathBuf> {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(d) = DIR.get() {
        return Ok(d.clone());
    }
    use windows_sys::Win32::UI::Shell::FOLDERID_ProgramData;
    let base = vt_core::win::known_folder(&FOLDERID_ProgramData).ok_or_else(|| anyhow::anyhow!("Can't find the ProgramData folder."))?;
    for k in 0..10 {
        let d = PathBuf::from(&base).join(if k == 0 { "VibeTree".to_string() } else { format!("VibeTree.{k}") });
        match create_admin_dir(&d) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(183) => {
                if !is_admin_only(&d) {
                    continue;
                }
            }
            Err(e) => return Err(e.into()),
        }
        return Ok(DIR.get_or_init(|| d).clone());
    }
    anyhow::bail!("Couldn't find a folder in {base} that only administrators can change.")
}

const ADMIN_ONLY_SDDL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

fn create_admin_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let mut sd = std::ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w(ADMIN_ONLY_SDDL).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
    let ok = unsafe { CreateDirectoryW(w(&dir.to_string_lossy()).as_ptr(), &sa) };
    let e = std::io::Error::last_os_error();
    unsafe { LocalFree(sd as _) };
    if ok == 0 {
        return Err(e);
    }
    Ok(())
}

/// Whether an existing `dir` is a real folder (not a link) owned by SYSTEM or
/// Administrators, with a protected DACL that grants nobody else anything.
fn is_admin_only(dir: &std::path::Path) -> bool {
    use windows_sys::Win32::Foundation::{LocalFree, GENERIC_READ};
    use windows_sys::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let path: Vec<u16> = dir.to_string_lossy().encode_utf16().chain(Some(0)).collect();
    unsafe {
        let h = CreateFileW(
            path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        );
        let Some(h) = vt_core::win::Handle::valid(h) else { return false };
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(h.0, &mut info) == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return false;
        }
        let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let mut sd = std::ptr::null_mut();
        if GetSecurityInfo(h.0, SE_FILE_OBJECT, what, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd) != 0 {
            return false;
        }
        let mut s: *mut u16 = std::ptr::null_mut();
        let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, what, &mut s, std::ptr::null_mut()) != 0;
        LocalFree(sd as _);
        if !ok {
            return false;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        sddl_is_admin_only(&sddl)
    }
}

/// `O:` is SYSTEM or Administrators, the DACL is protected (`D:P…`), and every entry in it
/// names SYSTEM or Administrators.
fn sddl_is_admin_only(s: &str) -> bool {
    let Some((owner, dacl)) = s.strip_prefix("O:").and_then(|r| r.split_once("D:")) else { return false };
    let Some(first) = dacl.find('(') else { return false };
    matches!(owner, "BA" | "SY")
        && dacl[..first].contains('P')
        && dacl[first..].split(')').filter(|a| !a.is_empty()).all(|a| matches!(a.rsplit(';').next(), Some("SY" | "BA")))
}

/// One run of the elevated helper: its output folder (which the helper creates) and the
/// cancel marker beside it.
pub struct Job {
    pub out: PathBuf,
    jobfile: Option<PathBuf>,
}

impl Job {
    /// A fresh, unused output path under `tmp`, unique to this run. An elevated UI uses
    /// [`admin_dir`]'s `tmp` instead, since it writes the job file and cleans up itself.
    pub fn new(kind: &str) -> anyhow::Result<Job> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = if vt_core::win::is_elevated() {
            let d = admin_dir()?.join("tmp");
            std::fs::create_dir_all(&d)?;
            d
        } else {
            data_dir("tmp")
        };
        Ok(Job { out: tmp.join(format!("{kind}-{}-{nanos}-{n}", std::process::id())), jobfile: None })
    }

    pub fn cancel_marker(&self) -> PathBuf {
        crate::helper::side(&self.out, ".cancel")
    }

    /// Writes the ids to a job file and runs `this exe <verb> <jobs> <sha256> <out>` elevated.
    pub fn start_with_ids(&mut self, verb: &str, ids: &[String]) -> anyhow::Result<Running> {
        let bytes = serde_json::to_vec(ids)?;
        let jobfile = crate::helper::side(&self.out, ".json");
        std::fs::write(&jobfile, &bytes)?;
        self.jobfile = Some(jobfile.clone());
        let hash = crate::helper::sha256_hex(&bytes);
        anyhow::ensure!(!hash.is_empty(), "couldn't hash the job file");
        run_helper(&[verb.into(), jobfile.to_string_lossy().into_owned(), hash, self.out.to_string_lossy().into_owned()])
    }
}

impl Drop for Job {
    /// Removes the output folder, job file and cancel marker. The user may delete them even
    /// though only the helper could write them.
    fn drop(&mut self) {
        if let Ok(rd) = std::fs::read_dir(&self.out) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let _ = std::fs::remove_dir(&self.out);
        let _ = std::fs::remove_file(self.cancel_marker());
        if let Some(j) = &self.jobfile {
            let _ = std::fs::remove_file(j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_only_folders() {
        assert!(sddl_is_admin_only("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"));
        assert!(sddl_is_admin_only("O:SYD:PAI(A;OICI;FA;;;SY)(A;OICIID;FA;;;BA)"));
        assert!(!sddl_is_admin_only("O:BAD:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"), "inherits from its parent");
        assert!(!sddl_is_admin_only("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BU)"), "users can write");
        assert!(!sddl_is_admin_only("O:S-1-5-21-1-2-3-1001D:P(A;OICI;FA;;;BA)"), "owned by a user");
        assert!(!sddl_is_admin_only("O:BAD:P"), "no entries at all");
        // A folder this test (a standard user) makes is owned by that user.
        let d = std::env::temp_dir().join(format!("vt-admin-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        if !vt_core::win::is_elevated() {
            assert!(!is_admin_only(&d));
        }
        std::fs::remove_dir(&d).unwrap();
    }
}
