//! Registry entries that point at programs that are no longer there.
//!
//! Only references that can be verified are reported: a startup entry (Run, RunOnce), an
//! uninstall entry, an App Paths registration or a file type's open command whose program
//! is checked on disk and is missing. There are no "registry cleaner" heuristics. Anything
//! that can't be checked (a drive that isn't connected, a network share, a command run
//! through `rundll32` or `cmd` with nothing clearly a path after it, a variable this PC
//! doesn't define) is `unknown`, never `broken`, and only `broken` entries can be fixed.
//!
//! Variables are expanded with [`cleanup::expand`], so the folders Windows knows
//! (SystemRoot, ProgramFiles, LocalAppData, …) come from Windows and not the environment.
//!
//! Where entries are read from is a [`Base`], so tests can point every root at scratch keys
//! under `HKCU\Software\VibeTreeTest\…`. Ids name the kind, the root and the value or key
//! name, never a registry path: whoever acts on an id (the elevated helper included) maps
//! the root to a fixed place and reads the entry again itself.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use winreg::enums::*;
use winreg::types::FromRegValue;
use winreg::{RegKey, RegValue};

use crate::{cleanup, win};

const RUN: &str = r"Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"Microsoft\Windows\CurrentVersion\RunOnce";
const UNINSTALL: &str = r"Microsoft\Windows\CurrentVersion\Uninstall";
const APP_PATHS: &str = r"Microsoft\Windows\CurrentVersion\App Paths";
const CLASSES: &str = "Classes";

// ---------- where entries live ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hive {
    User,
    Machine,
}

/// One registry root, as two addresses: how it is opened (hive, view flag, the path that
/// stands for `SOFTWARE`) and how `reg.exe` and `.reg` files name it. The 32-bit view is a
/// flag when opening but `SOFTWARE\WOW6432Node` in a `.reg` file.
#[derive(Clone, Debug)]
struct Root {
    tag: &'static str,
    hive: Hive,
    view: u32,
    open: String,
    export: String,
    machine: bool,
}

impl Root {
    fn hkey(&self) -> RegKey {
        RegKey::predef(match self.hive {
            Hive::User => HKEY_CURRENT_USER,
            Hive::Machine => HKEY_LOCAL_MACHINE,
        })
    }
    fn open(&self, sub: &str, access: u32) -> std::io::Result<RegKey> {
        self.hkey().open_subkey_with_flags(format!("{}\\{sub}", self.open), access | self.view)
    }
    fn export_path(&self, sub: &str) -> String {
        format!("{}\\{sub}", self.export)
    }
}

/// The registry roots entries are read from and fixed in.
#[derive(Clone, Debug)]
pub struct Base {
    roots: Vec<Root>,
}

const TAGS: [(&str, bool); 3] = [("HKCU", false), ("HKLM64", true), ("HKLM32", true)];

impl Base {
    /// The real roots: your keys (HKCU) and the machine's (HKLM, 64- and 32-bit views).
    pub fn system() -> Base {
        Base {
            roots: vec![
                Root { tag: "HKCU", hive: Hive::User, view: 0, open: "Software".into(), export: r"HKEY_CURRENT_USER\Software".into(), machine: false },
                Root { tag: "HKLM64", hive: Hive::Machine, view: KEY_WOW64_64KEY, open: "SOFTWARE".into(), export: r"HKEY_LOCAL_MACHINE\SOFTWARE".into(), machine: true },
                Root { tag: "HKLM32", hive: Hive::Machine, view: KEY_WOW64_32KEY, open: "SOFTWARE".into(), export: r"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node".into(), machine: true },
            ],
        }
    }

    /// Every root under `HKCU\<under>\<tag>`, for tests. `under` must sit below
    /// `Software\VibeTreeTest`.
    pub fn scratch(under: &str) -> Base {
        assert!(under.to_ascii_lowercase().starts_with(r"software\vibetreetest\"), "scratch keys live under Software\\VibeTreeTest");
        Base {
            roots: TAGS
                .iter()
                .map(|&(tag, machine)| Root { tag, hive: Hive::User, view: 0, open: format!("{under}\\{tag}"), export: format!("HKEY_CURRENT_USER\\{under}\\{tag}"), machine })
                .collect(),
        }
    }

    fn root(&self, tag: &str) -> Option<&Root> {
        self.roots.iter().find(|r| r.tag == tag)
    }
}

// ---------- what is reported ----------

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Run,
    RunOnce,
    Uninstall,
    AppPaths,
    Assoc,
}

impl Kind {
    pub fn slug(self) -> &'static str {
        match self {
            Kind::Run => "run",
            Kind::RunOnce => "runonce",
            Kind::Uninstall => "uninstall",
            Kind::AppPaths => "apppaths",
            Kind::Assoc => "assoc",
        }
    }
    fn from_slug(s: &str) -> Option<Kind> {
        [Kind::Run, Kind::RunOnce, Kind::Uninstall, Kind::AppPaths, Kind::Assoc].into_iter().find(|k| k.slug() == s)
    }
    fn sub(self) -> &'static str {
        match self {
            Kind::Run => RUN,
            Kind::RunOnce => RUN_ONCE,
            Kind::Uninstall => UNINSTALL,
            Kind::AppPaths => APP_PATHS,
            Kind::Assoc => CLASSES,
        }
    }
    /// Run and RunOnce entries are values; the others are keys.
    fn is_value(self) -> bool {
        matches!(self, Kind::Run | Kind::RunOnce)
    }
    /// File associations are report-only: Settings → Default apps fixes them properly.
    pub fn fixable(self) -> bool {
        !matches!(self, Kind::Assoc)
    }
    fn on(self, tag: &str) -> bool {
        !(self == Kind::Assoc && tag == "HKLM32")
    }
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// The program it points at was checked and is missing.
    Broken,
    /// It might be broken, but that can't be checked right now.
    Unknown,
}

#[derive(Serialize, Clone, Debug)]
pub struct Entry {
    /// `<kind>|<root>|<value or key name>`.
    pub id: String,
    pub kind: Kind,
    pub root: &'static str,
    pub machine: bool,
    /// What you'd recognise: the startup entry's name, the program's DisplayName, the exe
    /// name for App Paths, the file type's ProgID.
    pub name: String,
    /// The registry key, as Regedit shows it.
    pub key: String,
    /// The value name for Run and RunOnce entries; empty for keys.
    pub value: String,
    /// The command or path as stored.
    pub command: String,
    /// The file that was checked.
    pub target: String,
    pub status: Status,
    pub evidence: String,
    pub fixable: bool,
}

pub struct Report {
    pub entries: Vec<Entry>,
    /// Entries looked at.
    pub checked: u32,
    /// True when the file-type scan stopped at its cap.
    pub assoc_capped: bool,
}

/// How many file-type keys to look at, at most, per root.
pub const ASSOC_CAP: usize = 40_000;
const ASSOC_TIME: Duration = Duration::from_secs(6);

/// Reads every entry under `base` and returns the ones that are broken or can't be checked.
pub fn scan(base: &Base, p: &dyn Probe, assoc_cap: usize) -> Report {
    let mut out = Report { entries: Vec::new(), checked: 0, assoc_capped: false };
    for root in &base.roots {
        for kind in [Kind::Run, Kind::RunOnce, Kind::Uninstall, Kind::AppPaths, Kind::Assoc] {
            if !kind.on(root.tag) {
                continue;
            }
            let Ok(k) = root.open(kind.sub(), KEY_READ) else { continue };
            let names: Vec<String> = if kind.is_value() {
                k.enum_values().flatten().map(|(n, _)| n).filter(|n| !n.is_empty()).collect()
            } else {
                k.enum_keys().flatten().collect()
            };
            let t0 = Instant::now();
            let mut seen = 0usize;
            for name in names {
                if kind == Kind::Assoc {
                    if name.starts_with('.') || name.starts_with('*') {
                        continue;
                    }
                    seen += 1;
                    if seen > assoc_cap || t0.elapsed() > ASSOC_TIME {
                        out.assoc_capped = true;
                        break;
                    }
                }
                let Some(raw) = read(root, kind, &name) else { continue };
                out.checked += 1;
                if let Some(e) = judge(root, kind, &name, &raw, p) {
                    out.entries.push(e);
                }
            }
        }
    }
    out.entries.sort_by(|a, b| (a.status != Status::Broken).cmp(&(b.status != Status::Broken)).then(a.kind.slug().cmp(b.kind.slug())).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// Reads one entry by id and judges it again. `Ok(None)` when it is there but no longer
/// broken or worth reporting; an error when the id is malformed or the entry is gone.
pub fn check_one(base: &Base, id: &str, p: &dyn Probe) -> anyhow::Result<Option<Entry>> {
    let (kind, root, name) = parse_id(base, id)?;
    let raw = read(root, kind, name).ok_or_else(|| anyhow::anyhow!("The entry is no longer in the registry"))?;
    Ok(judge(root, kind, name, &raw, p))
}

/// A short label for the administrator confirmation: "Startup entry: Foo". Machine-wide
/// entries only, since only those go to the helper.
pub fn describe(base: &Base, id: &str) -> Option<String> {
    let (kind, root, name) = parse_id(base, id).ok()?;
    if !root.machine || !kind.fixable() {
        return None;
    }
    let raw = read(root, kind, name)?;
    Some(match kind {
        Kind::Run => format!("Startup entry: {}", raw.display),
        Kind::RunOnce => format!("Run-once entry: {}", raw.display),
        Kind::Uninstall => format!("Uninstall entry: {}", raw.display),
        Kind::AppPaths => format!("App path: {}", raw.display),
        Kind::Assoc => return None,
    })
}

/// Whether `id` names a machine-wide entry (one that needs the elevated helper to change).
pub fn is_machine(base: &Base, id: &str) -> bool {
    parse_id(base, id).is_ok_and(|(_, r, _)| r.machine)
}

fn parse_id<'a, 'b>(base: &'a Base, id: &'b str) -> anyhow::Result<(Kind, &'a Root, &'b str)> {
    let mut it = id.splitn(3, '|');
    let (Some(k), Some(tag), Some(name)) = (it.next(), it.next(), it.next()) else { anyhow::bail!("Not a registry entry id") };
    let kind = Kind::from_slug(k).ok_or_else(|| anyhow::anyhow!("Not a registry entry id"))?;
    let root = base.root(tag).filter(|r| kind.on(r.tag)).ok_or_else(|| anyhow::anyhow!("Not a registry entry id"))?;
    anyhow::ensure!(!name.is_empty() && !name.contains('\0'), "Not a registry entry id");
    // Key names are single path segments; anything else could reach outside the list.
    if !kind.is_value() {
        anyhow::ensure!(!name.contains('\\') && !name.contains('/') && name != "." && name != "..", "Not a registry entry id");
    }
    Ok((kind, root, name))
}

/// What an entry holds, as read from the registry.
struct Raw {
    display: String,
    command: String,
    /// InstallLocation, for uninstall entries.
    location: String,
}

fn read(root: &Root, kind: Kind, name: &str) -> Option<Raw> {
    let s = |k: &RegKey, n: &str| string_value(k, n).unwrap_or_default();
    match kind {
        Kind::Run | Kind::RunOnce => {
            let k = root.open(kind.sub(), KEY_READ).ok()?;
            let command = string_value(&k, name)?;
            Some(Raw { display: name.to_string(), command, location: String::new() })
        }
        Kind::Uninstall => {
            let k = root.open(&format!("{}\\{name}", kind.sub()), KEY_READ).ok()?;
            let display = s(&k, "DisplayName").trim().to_string();
            Some(Raw {
                display: if display.is_empty() { name.to_string() } else { display },
                command: s(&k, "UninstallString"),
                location: s(&k, "InstallLocation").trim().trim_matches('"').trim_end_matches('\\').to_string(),
            })
        }
        Kind::AppPaths => {
            let k = root.open(&format!("{}\\{name}", kind.sub()), KEY_READ).ok()?;
            Some(Raw { display: name.to_string(), command: s(&k, ""), location: String::new() })
        }
        Kind::Assoc => {
            let k = root.open(&format!("{}\\{name}\\shell\\open\\command", kind.sub()), KEY_READ).ok()?;
            Some(Raw { display: name.to_string(), command: s(&k, ""), location: String::new() })
        }
    }
}

/// A REG_SZ or REG_EXPAND_SZ value as stored (not expanded). `None` for other types.
fn string_value(k: &RegKey, name: &str) -> Option<String> {
    let v = k.get_raw_value(name).ok()?;
    matches!(v.vtype, REG_SZ | REG_EXPAND_SZ).then(|| String::from_reg_value(&v).ok()).flatten()
}

fn judge(root: &Root, kind: Kind, name: &str, raw: &Raw, p: &dyn Probe) -> Option<Entry> {
    if raw.command.trim().is_empty() {
        return None;
    }
    let mut verdict = classify(&raw.command, p);
    let mut evidence = String::new();
    if kind == Kind::Uninstall {
        // Broken only when the uninstaller is gone *and* so is the folder it was installed in.
        if let Verdict::Broken(prog) = &verdict {
            if raw.location.is_empty() {
                evidence = format!("Its uninstaller ({prog}) doesn't exist, and it names no install folder. Windows still lists it under installed apps, but removing it there can't work.");
            } else {
                match check_path(&raw.location, p) {
                    Verdict::Broken(_) => {
                        evidence = format!("Its uninstaller ({prog}) doesn't exist, and neither does its install folder ({}). Windows still lists it under installed apps, but removing it there can't work.", raw.location)
                    }
                    Verdict::Unknown { notable: true, why, .. } => verdict = Verdict::Unknown { target: raw.location.clone(), why, notable: true },
                    _ => return None,
                }
            }
        }
    }
    if root.machine && (uses_user_var(&raw.command) || uses_user_var(&raw.location)) {
        if let Verdict::Broken(t) = verdict {
            verdict = Verdict::Unknown { target: t, why: "It is machine-wide but names a per-user folder, which is different for each account on this PC".into(), notable: true };
        }
    }
    let (status, target) = match verdict {
        Verdict::Ok => return None,
        Verdict::Unknown { notable: false, .. } => return None,
        Verdict::Broken(t) => (Status::Broken, t),
        Verdict::Unknown { target, why, notable: true } => {
            evidence = format!("{why}, so VibeTree can't check whether {target} is still there. It is left alone.");
            (Status::Unknown, target)
        }
    };
    if evidence.is_empty() {
        evidence = match kind {
            Kind::Run => format!("Starts {target} when you sign in, but that file doesn't exist."),
            Kind::RunOnce => format!("Was set to run {target} once at the next sign-in, but that file doesn't exist."),
            Kind::AppPaths => format!("Lets Windows start {name} by name, but it points at {target}, which doesn't exist."),
            Kind::Assoc => format!("Opens this kind of file with {target}, which doesn't exist. Pick another app for it in Settings → Default apps."),
            Kind::Uninstall => String::new(),
        };
    }
    let sub = match kind {
        Kind::Run | Kind::RunOnce => kind.sub().to_string(),
        Kind::Assoc => format!("{}\\{name}\\shell\\open\\command", kind.sub()),
        Kind::Uninstall | Kind::AppPaths => format!("{}\\{name}", kind.sub()),
    };
    Some(Entry {
        id: format!("{}|{}|{name}", kind.slug(), root.tag),
        kind,
        root: root.tag,
        machine: root.machine,
        name: raw.display.clone(),
        key: root.export_path(&sub),
        value: if kind.is_value() { name.to_string() } else { String::new() },
        command: raw.command.clone(),
        target,
        status,
        evidence,
        fixable: status == Status::Broken && kind.fixable(),
    })
}

// ---------- the classifier ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exists {
    Yes,
    No,
    /// The drive or share didn't answer.
    Offline,
    /// Windows wouldn't say (access denied, a name it can't parse).
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Drive {
    Ready,
    /// A removable or network drive that is assigned but not reachable.
    Offline,
    /// No drive has this letter right now.
    Missing,
}

/// What the classifier needs from the machine. [`System`] is the real one; tests use fakes.
pub trait Probe {
    fn exists(&self, path: &str) -> Exists;
    fn drive(&self, letter: char) -> Drive;
    /// The value of `%name%`, or `None` when it isn't defined.
    fn var(&self, name: &str) -> Option<String>;
    /// Where Windows would find a program given by name alone (System32, SysWOW64, the
    /// Windows folder, PATH, App Paths), if anywhere.
    fn find_bare(&self, name: &str) -> Option<String>;
    /// System32 and SysWOW64.
    fn system_dirs(&self) -> (String, String);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// The program, checked and missing.
    Broken(String),
    /// Can't be checked. `notable` when there is a real reason to suspect it (drive offline,
    /// a bare name Windows' usual folders don't have); others aren't reported.
    Unknown { target: String, why: String, notable: bool },
}

fn unknown(target: &str, why: impl Into<String>, notable: bool) -> Verdict {
    Verdict::Unknown { target: target.to_string(), why: why.into(), notable }
}

/// Programs that run something else; what they run is checked when it is clearly a path.
const WRAPPERS: &[&str] = &["rundll32", "cmd", "wscript", "cscript", "powershell", "pwsh", "msiexec", "explorer", "mshta", "regsvr32", "conhost", "start"];

/// Extensions that end an unquoted program path.
const EXTS: &[&str] = &[".exe", ".com", ".bat", ".cmd", ".dll", ".cpl", ".msc", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".ps1", ".lnk", ".scr", ".hta", ".msi"];

/// Variables that point at a different folder for each account.
const USER_VARS: &[&str] = &["%localappdata%", "%appdata%", "%userprofile%", "%temp%", "%tmp%", "%homepath%", "%homedrive%", "%username%", "%onedrive%"];

fn uses_user_var(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    USER_VARS.iter().any(|v| l.contains(v))
}

/// Judges a command line: does the program it starts (or the file a wrapper runs) exist?
pub fn classify(cmd: &str, p: &dyn Probe) -> Verdict {
    let raw = cmd.trim();
    if raw.is_empty() {
        return unknown(raw, "The entry is empty", false);
    }
    let Some(line) = expand_vars(raw, &|v| p.var(v)) else {
        return unknown(raw, "It uses a variable this PC doesn't define", false);
    };
    let (cands, rest) = split_program(&line);
    let prog = cands[0].clone();
    if prog.is_empty() || prog.starts_with('%') {
        return unknown(&prog, "It doesn't name a program", false);
    }
    if prog.contains("://") || (prog.contains(':') && !is_drive_path(&prog)) {
        return unknown(&prog, "It opens a link, not a file", false);
    }
    let file = prog.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
    let stem = file.strip_suffix(".exe").unwrap_or(&file);
    if WRAPPERS.contains(&stem) {
        if is_drive_path(&prog) {
            // The wrapper itself, at a full path: that much can be checked.
            if let v @ (Verdict::Broken(_) | Verdict::Unknown { notable: true, .. }) = check_path(&prog, p) {
                return v;
            }
        }
        return match wrapper_target(stem, &rest) {
            Some(t) if is_drive_path(&t) || is_unc(&t) => check_path(&t, p),
            Some(t) if (stem == "rundll32" || stem == "regsvr32") && is_bare(&t) => match p.find_bare(&t) {
                Some(_) => Verdict::Ok,
                None => unknown(&t, "Windows' usual folders have no file by this name, but it might be found some other way", true),
            },
            _ => unknown(&prog, format!("It runs through {file}, and what that runs isn't clearly a file"), false),
        };
    }
    if is_unc(&prog) {
        return check_path(&prog, p);
    }
    if is_drive_path(&prog) {
        if cands.len() == 1 {
            return check_path(&prog, p);
        }
        // An unquoted path with spaces and no extension: Windows tries each place a space
        // could end it. Broken only if every one of those is checked and missing.
        let mut any_unknown: Option<Verdict> = None;
        for c in &cands {
            match check_path(c, p) {
                Verdict::Ok => return Verdict::Ok,
                Verdict::Broken(_) => {}
                v => any_unknown = any_unknown.or(Some(v)),
            }
        }
        return any_unknown.unwrap_or_else(|| Verdict::Broken(cands.last().cloned().unwrap_or_default()));
    }
    if is_bare(&prog) {
        return match p.find_bare(&prog) {
            Some(_) => Verdict::Ok,
            None => unknown(&prog, "Windows' usual folders and PATH have no program by this name, but it might be found some other way", true),
        };
    }
    unknown(&prog, "It names a relative path", false)
}

/// Checks one path on disk, trying what Windows would also try: `.exe` appended when there
/// is no extension, and SysWOW64 for System32 (32-bit programs see that one as System32).
pub fn check_path(path: &str, p: &dyn Probe) -> Verdict {
    let norm = path.trim().trim_matches('"').replace('/', "\\");
    let path = norm.trim_end_matches('\\');
    if path.is_empty() {
        return unknown(path, "It doesn't name a file", false);
    }
    if is_unc(path) {
        return unknown(path, "It's on a network share, which VibeTree doesn't check", true);
    }
    if !is_drive_path(path) {
        return unknown(path, "It names a relative path", false);
    }
    let letter = path.as_bytes()[0].to_ascii_uppercase() as char;
    match p.drive(letter) {
        Drive::Ready => {}
        Drive::Offline | Drive::Missing => return unknown(path, format!("It's on drive {letter}:, which isn't connected right now"), true),
    }
    let mut cands = vec![path.to_string()];
    let file = path.rsplit('\\').next().unwrap_or("");
    if !file.contains('.') {
        cands.push(format!("{path}.exe"));
    }
    let (sys, wow) = p.system_dirs();
    let lower = path.to_ascii_lowercase();
    let sysl = format!("{}\\", sys.to_ascii_lowercase());
    if lower.starts_with(&sysl) {
        cands.push(format!("{wow}\\{}", &path[sysl.len()..]));
    }
    if let Some(i) = lower.find("\\sysnative\\") {
        cands.push(format!("{sys}\\{}", &path[i + "\\sysnative\\".len()..]));
    }
    let mut saw_unknown = false;
    for c in &cands {
        match p.exists(c) {
            Exists::Yes => return Verdict::Ok,
            Exists::No => {}
            Exists::Offline => return unknown(path, format!("Drive {letter}: didn't answer"), true),
            Exists::Unknown => saw_unknown = true,
        }
    }
    if saw_unknown {
        return unknown(path, "Windows wouldn't say whether it exists", false);
    }
    Verdict::Broken(path.to_string())
}

fn is_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn is_unc(s: &str) -> bool {
    s.starts_with("\\\\")
}

fn is_bare(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\\', '/', ':'])
}

/// Expands `%NAME%` where NAME starts with a letter or `_` and is at least two characters.
/// Placeholders like `%1`, `%*` and `%L` stay as they are. `None` if a variable is undefined.
pub fn expand_vars(s: &str, var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('%') {
        out.push_str(&rest[..a]);
        let after = &rest[a + 1..];
        let name_ok = |n: &str| {
            n.len() >= 2 && n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && n.chars().all(|c| c.is_ascii_alphanumeric() || "_()-.".contains(c))
        };
        match after.find('%') {
            Some(b) if name_ok(&after[..b]) => {
                out.push_str(&var(&after[..b])?);
                rest = &after[b + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Some(out)
}

/// The program at the start of a command line and the rest of it. For an unquoted command
/// with spaces and no extension, every place Windows would try (each space, then the whole
/// line) comes back, shortest first; otherwise there is one.
fn split_program(line: &str) -> (Vec<String>, String) {
    let c = line.trim();
    if let Some(r) = c.strip_prefix('"') {
        let (prog, rest) = r.split_once('"').unwrap_or((r, ""));
        return (vec![prog.to_string()], rest.trim().to_string());
    }
    // A bare first word (`rundll32 x.dll,Y`, `notepad.exe file`) is a program with arguments.
    let first = c.split(' ').next().unwrap_or("");
    if is_bare(first) {
        return (vec![first.to_string()], c[first.len()..].trim().to_string());
    }
    let lower = c.to_ascii_lowercase();
    // Each extension that ends a word. A folder name can hold one too (`C:\Tools\App.exe
    // Files\run.exe`), so each is a place the program might end, shortest first.
    let mut ends: Vec<usize> = Vec::new();
    for e in EXTS {
        let mut from = 0;
        while let Some(i) = lower[from..].find(e) {
            let end = from + i + e.len();
            if matches!(lower.as_bytes().get(end), None | Some(b' ' | b',' | b'\t')) {
                ends.push(end);
            }
            from = end;
        }
    }
    ends.sort_unstable();
    ends.dedup();
    if let Some(&end) = ends.first() {
        let rest = c[end..].trim().to_string();
        // Only a later end that continues a path is a different program; one in the arguments isn't.
        let cands = ends.iter().filter(|&&e| e == end || is_drive_path(&c[..e]) && !c[end..e].trim_start().starts_with(['/', '-', '"']) && !is_drive_path(c[end..e].trim_start())).map(|&e| c[..e].to_string());
        return (cands.collect(), rest);
    }
    if !c.contains(' ') {
        return (vec![c.to_string()], String::new());
    }
    if !is_drive_path(c) {
        return (vec![first.to_string()], c[first.len()..].trim().to_string());
    }
    let mut cands: Vec<String> = c.match_indices(' ').map(|(i, _)| c[..i].to_string()).collect();
    cands.push(c.to_string());
    (cands, String::new())
}

/// One argument: quoted, or up to the next space.
fn token(s: &str) -> (String, &str) {
    let s = s.trim_start();
    if let Some(r) = s.strip_prefix('"') {
        let (t, rest) = r.split_once('"').unwrap_or((r, ""));
        return (t.to_string(), rest);
    }
    let end = s.find(' ').unwrap_or(s.len());
    (s[..end].to_string(), &s[end..])
}

/// The file a wrapper runs, when its arguments clearly name one.
fn wrapper_target(stem: &str, rest: &str) -> Option<String> {
    let rest = rest.trim();
    match stem {
        "rundll32" => {
            let r = rest.trim_start();
            let t = if let Some(q) = r.strip_prefix('"') { q.split('"').next().unwrap_or("").to_string() } else { r.split([',', ' ']).next().unwrap_or("").to_string() };
            let t = t.split(',').next().unwrap_or("").trim().to_string();
            (!t.is_empty()).then_some(t)
        }
        "regsvr32" => {
            let mut r = rest;
            loop {
                let (t, more) = token(r);
                if t.is_empty() {
                    return None;
                }
                if !t.starts_with('/') && !t.starts_with('-') {
                    return Some(t);
                }
                r = more;
            }
        }
        "cmd" => {
            let lower = rest.to_ascii_lowercase();
            let i = lower.find("/c ").or_else(|| lower.find("/k "))?;
            let (cands, _) = split_program(rest[i + 3..].trim());
            (cands.len() == 1).then(|| cands[0].clone()).filter(|t| is_drive_path(t) || is_unc(t))
        }
        "wscript" | "cscript" => {
            let mut r = rest;
            loop {
                let (t, more) = token(r);
                if t.is_empty() {
                    return None;
                }
                if !t.starts_with('/') {
                    // Unquoted with spaces: up to the script's extension.
                    if !r.trim_start().starts_with('"') {
                        let (cands, _) = split_program(r.trim_start());
                        return (cands.len() == 1).then(|| cands[0].clone());
                    }
                    return Some(t);
                }
                r = more;
            }
        }
        "powershell" | "pwsh" => {
            let mut r = rest;
            loop {
                let (t, more) = token(r);
                if t.is_empty() {
                    return None;
                }
                if t.eq_ignore_ascii_case("-file") || t.eq_ignore_ascii_case("/file") {
                    let (f, _) = token(more);
                    return (!f.is_empty()).then_some(f);
                }
                r = more;
            }
        }
        "explorer" => {
            let (t, _) = token(rest);
            let l = t.to_ascii_lowercase();
            (!t.is_empty() && !t.starts_with('/') && !l.starts_with("shell:") && !l.starts_with("::") && !l.contains("://")).then_some(t)
        }
        _ => None,
    }
}

// ---------- the real machine ----------

/// The real file system and environment. Drive states are looked up once per letter.
pub struct System {
    drives: RefCell<HashMap<char, Drive>>,
    sys: String,
    wow: String,
    windir: String,
}

impl Default for System {
    fn default() -> Self {
        Self::new()
    }
}

impl System {
    pub fn new() -> System {
        let windir = win::windows_dir();
        System { drives: RefCell::new(HashMap::new()), sys: win::system_dir(), wow: format!("{windir}\\SysWOW64"), windir }
    }
}

impl Probe for System {
    fn exists(&self, path: &str) -> Exists {
        use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
        // Plain paths, so `..` resolves the way Windows resolves it when it runs the command.
        if path.len() >= 260 {
            return Exists::Unknown;
        }
        let w = win::wide_nul(path);
        if unsafe { GetFileAttributesW(w.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
            return Exists::Yes;
        }
        match win::last_error() {
            2 | 3 => Exists::No,
            21 | 53 | 67 | 1231 => Exists::Offline,
            _ => Exists::Unknown,
        }
    }

    fn drive(&self, letter: char) -> Drive {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
        let letter = letter.to_ascii_uppercase();
        if let Some(d) = self.drives.borrow().get(&letter) {
            return *d;
        }
        let d = if !letter.is_ascii_uppercase() || unsafe { GetLogicalDrives() } & (1 << (letter as u8 - b'A')) == 0 {
            Drive::Missing
        } else {
            let root = win::wide_nul(&format!("{letter}:\\"));
            match unsafe { GetDriveTypeW(root.as_ptr()) } {
                3 | 6 => Drive::Ready,
                1 => Drive::Missing,
                _ => {
                    let ok = unsafe {
                        GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0)
                    };
                    if ok != 0 {
                        Drive::Ready
                    } else {
                        Drive::Offline
                    }
                }
            }
        };
        self.drives.borrow_mut().insert(letter, d);
        d
    }

    fn var(&self, name: &str) -> Option<String> {
        cleanup::expand(&format!("%{name}%"))
    }

    fn find_bare(&self, name: &str) -> Option<String> {
        let mut names = vec![name.to_string()];
        if !name.contains('.') {
            names.push(format!("{name}.exe"));
        }
        let mut dirs = vec![self.sys.clone(), self.wow.clone(), self.windir.clone()];
        if let Ok(path) = std::env::var("PATH") {
            dirs.extend(
                path.split(';')
                    .filter_map(|d| expand_vars(d.trim().trim_matches('"'), &|v| self.var(v)))
                    .map(|d| d.replace('/', "\\").trim_end_matches('\\').to_string())
                    .filter(|d| is_drive_path(d)),
            );
        }
        for d in &dirs {
            for n in &names {
                let c = format!("{d}\\{n}");
                if self.exists(&c) == Exists::Yes {
                    return Some(c);
                }
            }
        }
        // Registered with App Paths, the way ShellExecute finds programs by name.
        for (hive, view) in [(HKEY_CURRENT_USER, 0), (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY), (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY)] {
            for n in &names {
                if let Ok(k) = RegKey::predef(hive).open_subkey_with_flags(format!("Software\\{APP_PATHS}\\{n}"), KEY_READ | view) {
                    if let Some(v) = string_value(&k, "").filter(|v| !v.trim().is_empty()) {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    fn system_dirs(&self) -> (String, String) {
        (self.sys.clone(), self.wow.clone())
    }
}

// ---------- fixing ----------

/// Checks an entry is still broken and fixable and writes its backup to `dir`, without
/// changing anything. For machine-wide entries, which the elevated helper deletes: the
/// backup is written here, unelevated, into the user's own folder, before any elevation.
pub fn prepare(base: &Base, id: &str, p: &dyn Probe, dir: &Path, now: i64) -> anyhow::Result<(Entry, PathBuf)> {
    let e = still_broken(base, id, p)?;
    let file = backup(base, &e, dir, now)?;
    Ok((e, file))
}

/// Backs up and deletes one entry in this process. Refuses the delete if the backup fails.
pub fn fix(base: &Base, id: &str, p: &dyn Probe, dir: &Path, now: i64) -> anyhow::Result<PathBuf> {
    let (_, file) = prepare(base, id, p, dir, now)?;
    delete_raw(base, id)?;
    Ok(file)
}

/// Reads the entry again, checks it is still broken, then deletes it. No backup: this is
/// for the elevated helper, which must not write into the user's folders; the UI wrote the
/// backup with [`prepare`] before handing over the id.
pub fn delete_checked(base: &Base, id: &str, p: &dyn Probe) -> anyhow::Result<()> {
    still_broken(base, id, p)?;
    delete_raw(base, id)
}

/// Checks, without changing anything, that the entry is still broken and fixable.
pub fn recheck(base: &Base, id: &str, p: &dyn Probe) -> anyhow::Result<()> {
    still_broken(base, id, p).map(|_| ())
}

/// Deletes the entry. Removing a key isn't all-or-nothing: on an error, part of it may be
/// gone already, so the caller keeps the backup.
pub fn delete(base: &Base, id: &str) -> anyhow::Result<()> {
    delete_raw(base, id)
}

fn still_broken(base: &Base, id: &str, p: &dyn Probe) -> anyhow::Result<Entry> {
    let e = check_one(base, id, p)?.ok_or_else(|| anyhow::anyhow!("It isn't broken anymore, so it was left alone"))?;
    anyhow::ensure!(e.status == Status::Broken, "VibeTree can't check it right now, so it was left alone");
    anyhow::ensure!(e.fixable, "This kind of entry is fixed in Windows Settings");
    Ok(e)
}

fn delete_raw(base: &Base, id: &str) -> anyhow::Result<()> {
    let (kind, root, name) = parse_id(base, id)?;
    if kind.is_value() {
        let k = root.open(kind.sub(), KEY_READ | KEY_SET_VALUE).map_err(|e| anyhow::anyhow!("Couldn't open the key (error {})", e.raw_os_error().unwrap_or(0)))?;
        k.delete_value(name).map_err(|e| anyhow::anyhow!("Couldn't remove it (error {})", e.raw_os_error().unwrap_or(0)))?;
    } else {
        let k = root.open(kind.sub(), KEY_READ | KEY_WRITE | DELETE).map_err(|e| anyhow::anyhow!("Couldn't open the key (error {})", e.raw_os_error().unwrap_or(0)))?;
        k.delete_subkey_all(name).map_err(|e| anyhow::anyhow!("Couldn't remove it (error {})", e.raw_os_error().unwrap_or(0)))?;
    }
    Ok(())
}

/// `<dir>\<yyyymmdd-hhmmss>-<kind>.reg`, with `-2`, `-3`, … when that name is taken.
fn backup_path(dir: &Path, kind: Kind, now: i64) -> PathBuf {
    let d = crate::apps::ymd(now).replace('-', "");
    let s = now.rem_euclid(86_400);
    let stamp = format!("{d}-{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60);
    let mut n = 1u64;
    loop {
        let name = if n == 1 { format!("{stamp}-{}.reg", kind.slug()) } else { format!("{stamp}-{}-{n}.reg", kind.slug()) };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

/// Writes a `.reg` backup of exactly this entry: the one value for Run and RunOnce, the
/// whole key (`reg.exe export`) otherwise. Errors unless the file is there and not empty.
pub fn backup(base: &Base, e: &Entry, dir: &Path, now: i64) -> anyhow::Result<PathBuf> {
    let (kind, root, name) = parse_id(base, &e.id)?;
    std::fs::create_dir_all(dir).map_err(|err| anyhow::anyhow!("Couldn't create the backup folder (error {})", err.raw_os_error().unwrap_or(0)))?;
    let file = backup_path(dir, kind, now);
    if kind.is_value() {
        let k = root.open(kind.sub(), KEY_READ).map_err(|err| anyhow::anyhow!("Couldn't read the entry for its backup (error {})", err.raw_os_error().unwrap_or(0)))?;
        let v = k.get_raw_value(name).map_err(|err| anyhow::anyhow!("Couldn't read the entry for its backup (error {})", err.raw_os_error().unwrap_or(0)))?;
        let text = reg_text(&root.export_path(kind.sub()), name, &v);
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(|u| u.to_le_bytes()));
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&file).map_err(|err| anyhow::anyhow!("Couldn't write the backup (error {})", err.raw_os_error().unwrap_or(0)))?;
        f.write_all(&bytes).and_then(|_| f.sync_all()).map_err(|err| anyhow::anyhow!("Couldn't write the backup (error {})", err.raw_os_error().unwrap_or(0)))?;
    } else {
        let key = root.export_path(&format!("{}\\{name}", kind.sub()));
        reg_export(&key, &file)?;
    }
    let len = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    if len <= 2 {
        let _ = std::fs::remove_file(&file);
        anyhow::bail!("The backup came out empty");
    }
    Ok(file)
}

/// `reg.exe export <key> <file> /y`, with reg.exe from System32 and no window.
fn reg_export(key: &str, file: &Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    let st = std::process::Command::new(format!("{}\\reg.exe", win::system_dir()))
        .arg("export")
        .arg(key)
        .arg(file)
        .arg("/y")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| anyhow::anyhow!("Couldn't start reg.exe (error {})", e.raw_os_error().unwrap_or(0)))?;
    anyhow::ensure!(st.success(), "reg.exe couldn't export the key (code {})", st.code().unwrap_or(-1));
    Ok(())
}

/// A `.reg` file holding one value, in Regedit's format.
pub fn reg_text(key: &str, name: &str, v: &RegValue) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let lhs = if name.is_empty() { "@".to_string() } else { format!("\"{}\"", esc(name)) };
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(",");
    let t = v.vtype.clone() as u32;
    let rhs = match v.vtype {
        REG_SZ => {
            let w: Vec<u16> = v.bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let end = w.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
            let s = String::from_utf16(&w[..end]).ok().filter(|s| !s.contains(['\0', '\r', '\n']));
            match s {
                Some(s) => format!("\"{}\"", esc(&s)),
                None => format!("hex(1):{}", hex(&v.bytes)),
            }
        }
        REG_DWORD if v.bytes.len() == 4 => format!("dword:{:08x}", u32::from_le_bytes([v.bytes[0], v.bytes[1], v.bytes[2], v.bytes[3]])),
        REG_BINARY => format!("hex:{}", hex(&v.bytes)),
        _ => format!("hex({t:x}):{}", hex(&v.bytes)),
    };
    format!("Windows Registry Editor Version 5.00\r\n\r\n[{key}]\r\n{lhs}={rhs}\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        files: Vec<&'static str>,
        offline: Vec<char>,
        missing: Vec<char>,
    }

    impl Probe for Fake {
        fn exists(&self, path: &str) -> Exists {
            if self.files.iter().any(|f| f.eq_ignore_ascii_case(path)) {
                Exists::Yes
            } else {
                Exists::No
            }
        }
        fn drive(&self, l: char) -> Drive {
            if self.offline.contains(&l) {
                Drive::Offline
            } else if self.missing.contains(&l) {
                Drive::Missing
            } else {
                Drive::Ready
            }
        }
        fn var(&self, n: &str) -> Option<String> {
            match n.to_ascii_lowercase().as_str() {
                "systemroot" | "windir" => Some(r"C:\Windows".into()),
                "programfiles" => Some(r"C:\Program Files".into()),
                "localappdata" => Some(r"C:\Users\me\AppData\Local".into()),
                _ => None,
            }
        }
        fn find_bare(&self, n: &str) -> Option<String> {
            let mut names = vec![n.to_string()];
            if !n.contains('.') {
                names.push(format!("{n}.exe"));
            }
            names.iter().map(|n| format!(r"C:\Windows\System32\{n}")).find(|c| self.exists(c) == Exists::Yes)
        }
        fn system_dirs(&self) -> (String, String) {
            (r"C:\Windows\System32".into(), r"C:\Windows\SysWOW64".into())
        }
    }

    fn fake() -> Fake {
        Fake {
            files: vec![
                r"C:\Program Files\App\app.exe",
                r"C:\Windows\System32\notepad.exe",
                r"C:\Windows\System32\rundll32.exe",
                r"C:\Windows\System32\shell32.dll",
                r"C:\Windows\System32\cmd.exe",
                r"C:\Windows\SysWOW64\only32.exe",
                r"C:\Tools\run.bat",
                r"C:\Tools\App.exe Files\run.exe",
            ],
            offline: vec!['E'],
            missing: vec!['Z'],
        }
    }

    fn broken(v: &Verdict) -> bool {
        matches!(v, Verdict::Broken(_))
    }
    fn notable(v: &Verdict) -> bool {
        matches!(v, Verdict::Unknown { notable: true, .. })
    }
    fn quiet(v: &Verdict) -> bool {
        matches!(v, Verdict::Unknown { notable: false, .. })
    }

    #[test]
    fn plain_paths() {
        let p = fake();
        assert_eq!(classify(r#""C:\Program Files\App\app.exe" --min"#, &p), Verdict::Ok);
        assert_eq!(classify(r#""C:\Program Files\Gone\app.exe" --min"#, &p), Verdict::Broken(r"C:\Program Files\Gone\app.exe".into()));
        assert_eq!(classify(r"C:\Program Files\App\app.exe --min", &p), Verdict::Ok, "unquoted, ends at .exe");
        assert_eq!(classify(r"C:\Program Files\Gone\app.exe --min", &p), Verdict::Broken(r"C:\Program Files\Gone\app.exe".into()));
        assert_eq!(classify(r"C:\Program Files\App\app", &p), Verdict::Ok, ".exe is appended like CreateProcess does");
        assert!(broken(&classify(r"C:\Program Files\Gone\app", &p)), "every place a space could end it is missing");
        assert_eq!(classify(r"C:\Windows\System32\only32.exe", &p), Verdict::Ok, "32-bit programs see SysWOW64 as System32");
        assert_eq!(classify(r"C:\Windows\Sysnative\notepad.exe", &p), Verdict::Ok);
    }

    #[test]
    fn extension_inside_a_folder_name() {
        let p = fake();
        assert_eq!(classify(r"C:\Tools\App.exe Files\run.exe --x", &p), Verdict::Ok, "the first .exe ends a folder name, not the program");
        assert!(broken(&classify(r"C:\Tools\Gone.exe Files\run.exe --x", &p)), "broken only when every end is missing");
        assert_eq!(classify(r"C:\Program Files\App\app.exe --open C:\x\y.exe", &p), Verdict::Ok);
    }

    #[test]
    fn machine_entries_naming_user_folders_are_unknown() {
        let p = fake();
        let root = |machine| Root { tag: "T", hive: Hive::Machine, view: 0, open: "x".into(), export: "x".into(), machine };
        let raw = Raw { display: String::new(), command: r"%LOCALAPPDATA%\Gone\x.exe".into(), location: String::new() };
        let e = judge(&root(true), Kind::Run, "n", &raw, &p).expect("reported");
        assert!(matches!(e.status, Status::Unknown), "another account may have it");
        let e = judge(&root(false), Kind::Run, "n", &raw, &p).expect("reported");
        assert!(matches!(e.status, Status::Broken), "your own folder can be checked");
    }

    #[test]
    fn variables() {
        let p = fake();
        assert_eq!(classify(r"%SystemRoot%\System32\notepad.exe", &p), Verdict::Ok);
        assert!(broken(&classify(r"%ProgramFiles%\Gone\x.exe /s", &p)));
        assert!(quiet(&classify(r"%NoSuchVar%\x.exe", &p)), "an undefined variable is never broken");
        assert!(quiet(&classify(r#""%1" %*"#, &p)), "file-type placeholders");
        assert_eq!(classify(r#""C:\Program Files\App\app.exe" "%1""#, &p), Verdict::Ok);
        assert_eq!(expand_vars("a %1 b %L %* 50%", &|_| None).as_deref(), Some("a %1 b %L %* 50%"));
    }

    #[test]
    fn bare_names_are_never_broken() {
        let p = fake();
        assert_eq!(classify("notepad.exe", &p), Verdict::Ok);
        assert_eq!(classify("notepad", &p), Verdict::Ok);
        assert!(notable(&classify("nosuchtool.exe /x", &p)));
        assert!(!broken(&classify("nosuchtool", &p)));
    }

    #[test]
    fn wrappers() {
        let p = fake();
        assert_eq!(classify(r"rundll32.exe C:\Gone\x.dll,Entry", &p), Verdict::Broken(r"C:\Gone\x.dll".into()));
        assert_eq!(classify(r#"rundll32.exe "C:\Gone Dir\x.dll",Entry 1"#, &p), Verdict::Broken(r"C:\Gone Dir\x.dll".into()));
        assert_eq!(classify("rundll32.exe shell32.dll,Control_RunDLL", &p), Verdict::Ok);
        assert_eq!(classify("rundll32 shell32.dll,Control_RunDLL", &p), Verdict::Ok);
        assert!(notable(&classify("rundll32.exe gone.dll,X", &p)));
        assert!(quiet(&classify("cmd /c start foo", &p)));
        assert_eq!(classify(r#"cmd.exe /c "C:\Gone\run.bat""#, &p), Verdict::Broken(r"C:\Gone\run.bat".into()));
        assert_eq!(classify(r"C:\Windows\System32\cmd.exe /c C:\Tools\run.bat", &p), Verdict::Ok);
        assert!(quiet(&classify("powershell -NoProfile -Command Get-Thing", &p)));
        assert_eq!(classify(r"powershell.exe -NoProfile -File C:\Gone\s.ps1", &p), Verdict::Broken(r"C:\Gone\s.ps1".into()));
        assert_eq!(classify(r#"wscript.exe //B "C:\Gone\a.vbs""#, &p), Verdict::Broken(r"C:\Gone\a.vbs".into()));
        assert!(quiet(&classify("msiexec.exe /x {11111111-2222-3333-4444-555555555555}", &p)));
        assert!(quiet(&classify(r"explorer.exe shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}", &p)));
        assert!(broken(&classify(r"C:\Gone\rundll32.exe x.dll,Y", &p)), "a wrapper at a full path that is missing");
    }

    #[test]
    fn offline_and_network_are_unknown() {
        let p = fake();
        assert!(notable(&classify(r"E:\Tools\x.exe", &p)), "removable drive not connected");
        assert!(notable(&classify(r"Z:\x.exe", &p)), "no such drive right now");
        assert!(notable(&classify(r"\\nas\share\x.exe", &p)));
        assert!(notable(&classify(r"rundll32.exe E:\x.dll,Y", &p)));
        assert!(quiet(&classify("steam://rungameid/1", &p)));
        assert!(quiet(&classify(r"sub\x.exe", &p)));
    }

    #[test]
    fn reg_text_is_regedit_format() {
        let sz = RegValue { bytes: "C:\\a \"b\".exe\0".encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>().into(), vtype: REG_SZ };
        let t = reg_text(r"HKEY_CURRENT_USER\Software\X", "My \"app\"", &sz);
        assert!(t.starts_with("Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\X]\r\n"));
        assert!(t.contains("\"My \\\"app\\\"\"=\"C:\\\\a \\\"b\\\".exe\"\r\n"), "{t}");
        let ex = RegValue { bytes: "%A%\0".encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>().into(), vtype: REG_EXPAND_SZ };
        assert!(reg_text("K", "n", &ex).contains("\"n\"=hex(2):25,00,41,00,25,00,00,00\r\n"));
    }

    #[test]
    fn ids_name_one_entry() {
        let b = Base::system();
        assert!(parse_id(&b, "run|HKCU|My App").is_ok());
        assert!(parse_id(&b, r"run|HKCU|odd\name").is_ok(), "value names may hold backslashes");
        assert!(parse_id(&b, r"uninstall|HKLM64|..\..\Run").is_err());
        assert!(parse_id(&b, r"uninstall|HKLM64|a\b").is_err());
        assert!(parse_id(&b, "assoc|HKLM32|x").is_err());
        assert!(parse_id(&b, "run|HKXX|x").is_err());
        assert!(parse_id(&b, "nope|HKCU|x").is_err());
        assert!(is_machine(&b, "apppaths|HKLM32|x.exe") && !is_machine(&b, "apppaths|HKCU|x.exe"));
    }

    /// Deletes the scratch tree even when the test fails.
    struct Scratch(String);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.0);
            // And the parent, if no other test is using it.
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey(r"Software\VibeTreeTest");
        }
    }

    /// Only touches `HKCU\Software\VibeTreeTest\…` and a temp folder, both removed afterwards.
    #[test]
    fn fixes_scratch_keys_with_backups() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let under = format!(r"Software\VibeTreeTest\regcheck-{}-{nanos}", std::process::id());
        let _guard = Scratch(under.clone());
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let sys = win::system_dir();
        let gone = r"C:\VibeTreeNoSuchFolder\gone.exe";
        let mk = |p: &str| hkcu.create_subkey(format!("{under}\\{p}")).unwrap().0;

        let run = mk(r"HKCU\Microsoft\Windows\CurrentVersion\Run");
        run.set_value("VT broken", &format!("\"{gone}\" /min")).unwrap();
        run.set_value("VT fine", &format!("\"{sys}\\cmd.exe\" /c exit")).unwrap();
        let ex: Vec<u8> = "%SystemRoot%\\VibeTreeNoSuch.exe\0".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        run.set_raw_value("VT expand", &RegValue { bytes: ex.into(), vtype: REG_EXPAND_SZ }).unwrap();
        let un = mk(r"HKLM64\Microsoft\Windows\CurrentVersion\Uninstall\VTGoneApp");
        un.set_value("DisplayName", &"VibeTree Test App").unwrap();
        un.set_value("UninstallString", &format!("\"{gone}\"")).unwrap();
        let tmp = std::env::temp_dir();
        let kept = mk(r"HKLM64\Microsoft\Windows\CurrentVersion\Uninstall\VTFolderStays");
        kept.set_value("UninstallString", &format!("\"{gone}\"")).unwrap();
        kept.set_value("InstallLocation", &tmp.to_string_lossy().into_owned()).unwrap();
        mk(r"HKLM32\Microsoft\Windows\CurrentVersion\App Paths\vtnosuch.exe").set_value("", &gone).unwrap();
        mk(r"HKCU\Classes\VibeTreeTest.File\shell\open\command").set_value("", &format!("\"{gone}\" \"%1\"")).unwrap();

        let base = Base::scratch(&under);
        let p = System::new();
        let r = scan(&base, &p, ASSOC_CAP);
        let find = |id: &str| r.entries.iter().find(|e| e.id == id);
        assert!(find("run|HKCU|VT broken").is_some_and(|e| e.status == Status::Broken && e.fixable && e.target == gone));
        assert!(find("run|HKCU|VT expand").is_some_and(|e| e.status == Status::Broken));
        assert!(find("run|HKCU|VT fine").is_none());
        let u = find("uninstall|HKLM64|VTGoneApp").expect("uninstall entry");
        assert_eq!(u.name, "VibeTree Test App");
        assert!(u.machine && u.fixable);
        assert!(find("uninstall|HKLM64|VTFolderStays").is_none(), "its folder still exists");
        assert!(find("apppaths|HKLM32|vtnosuch.exe").is_some_and(|e| e.status == Status::Broken));
        let a = find("assoc|HKCU|VibeTreeTest.File").expect("file type");
        assert!(a.status == Status::Broken && !a.fixable, "file types are report-only");
        assert_eq!(r.entries.len(), 5, "{:#?}", r.entries.iter().map(|e| &e.id).collect::<Vec<_>>());
        assert_eq!(describe(&base, "uninstall|HKLM64|VTGoneApp").as_deref(), Some("Uninstall entry: VibeTree Test App"));

        let dir = tmp.join(format!("vt-regbackup-{}-{nanos}", std::process::id()));
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _dir = Dir(dir.clone());
        let now = 1_790_000_000;
        assert!(fix(&base, "assoc|HKCU|VibeTreeTest.File", &p, &dir, now).is_err(), "report-only");
        assert!(fix(&base, "run|HKCU|VT fine", &p, &dir, now).is_err(), "not broken");

        let b1 = fix(&base, "run|HKCU|VT broken", &p, &dir, now).unwrap();
        let b2 = fix(&base, "run|HKCU|VT expand", &p, &dir, now).unwrap();
        let b3 = fix(&base, "uninstall|HKLM64|VTGoneApp", &p, &dir, now).unwrap();
        let (_, b4) = prepare(&base, "apppaths|HKLM32|vtnosuch.exe", &p, &dir, now).unwrap();
        assert!(hkcu.open_subkey(format!(r"{under}\HKLM32\Microsoft\Windows\CurrentVersion\App Paths\vtnosuch.exe")).is_ok(), "prepare only backs up");
        delete_checked(&base, "apppaths|HKLM32|vtnosuch.exe", &p).unwrap();
        assert_eq!(b1.file_name().unwrap().to_string_lossy(), "20260921-141320-run.reg");
        assert_eq!(b2.file_name().unwrap().to_string_lossy(), "20260921-141320-run-2.reg");
        for b in [&b1, &b2, &b3, &b4] {
            let bytes = std::fs::read(b).unwrap();
            assert_eq!(&bytes[..2], &[0xFF, 0xFE], "UTF-16LE with a BOM");
            let w: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            assert!(String::from_utf16_lossy(&w).starts_with("Windows Registry Editor Version 5.00\r\n"));
        }

        let run = hkcu.open_subkey(format!(r"{under}\HKCU\Microsoft\Windows\CurrentVersion\Run")).unwrap();
        assert!(run.get_raw_value("VT broken").is_err() && run.get_raw_value("VT expand").is_err());
        assert!(run.get_raw_value("VT fine").is_ok());
        assert!(hkcu.open_subkey(format!(r"{under}\HKLM64\Microsoft\Windows\CurrentVersion\Uninstall\VTGoneApp")).is_err());
        assert!(hkcu.open_subkey(format!(r"{under}\HKLM64\Microsoft\Windows\CurrentVersion\Uninstall\VTFolderStays")).is_ok());

        // The backups restore what was removed: they name only the scratch keys.
        let import = |f: &Path| {
            use std::os::windows::process::CommandExt;
            std::process::Command::new(format!("{sys}\\reg.exe")).arg("import").arg(f).creation_flags(0x0800_0000).output().unwrap().status.success()
        };
        assert!(import(&b1) && import(&b2) && import(&b3));
        let back: String = run.get_value("VT broken").unwrap();
        assert_eq!(back, format!("\"{gone}\" /min"));
        let v = run.get_raw_value("VT expand").unwrap();
        assert_eq!(v.vtype, REG_EXPAND_SZ);
        assert_eq!(String::from_reg_value(&v).unwrap(), "%SystemRoot%\\VibeTreeNoSuch.exe");
        let u = hkcu.open_subkey(format!(r"{under}\HKLM64\Microsoft\Windows\CurrentVersion\Uninstall\VTGoneApp")).unwrap();
        assert_eq!(u.get_value::<String, _>("DisplayName").unwrap(), "VibeTree Test App");
    }
}
