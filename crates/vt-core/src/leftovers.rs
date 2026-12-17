//! Folders that programs no longer installed probably left behind.
//!
//! Candidates are the folders directly inside LocalAppData, Roaming AppData, LocalLow and
//! ProgramData (found through Windows, not environment variables). A folder is kept out of
//! the list when any of these holds:
//! - its name, normalised, matches an installed program's name, publisher or install folder;
//! - an installed program, a running program or a startup entry lives inside it;
//! - it is Windows' own, a driver vendor's, a developer tool's cache, or VibeTree's;
//! - it holds a crypto wallet or game saves near its top (see [`holds_irreplaceable`]);
//! - anything inside changed (or arrived) in the last [`QUIET_DAYS`] days, or its dates
//!   couldn't all be read;
//! - it holds less than [`MIN_BYTES`].
//!
//! What is left is a guess, and says so: each row carries the evidence and a low or medium
//! confidence. Removal is only ever to the Recycle Bin and only from your own folders; see
//! [`check_removable`].

use std::collections::HashSet;
use std::path::Path;

use serde::Serialize;

use crate::apps::{self, App};
use crate::model::Tree;
use crate::{cleanup, walk, win};

/// Nothing inside may have changed for this long.
pub const QUIET_DAYS: i64 = 90;
/// Smaller folders aren't worth a decision.
pub const MIN_BYTES: u64 = 1 << 20;
/// How many entries the date check reads in one folder tree before giving up on it.
const WALK_BUDGET: usize = 200_000;

#[derive(Serialize, Clone, Debug)]
pub struct Leftover {
    pub path: String,
    pub name: String,
    /// "Local", "Roaming", "LocalLow" or "ProgramData".
    pub root: &'static str,
    pub bytes: u64,
    pub files: u64,
    /// "scan" when the size comes from the loaded scan, "measured" otherwise.
    pub size_source: &'static str,
    /// Unix seconds of the newest change found inside.
    pub newest: i64,
    /// 1 low, 2 medium. Never high: these are guesses.
    pub confidence: u8,
    pub evidence: String,
    /// In your own folders, so it can go to the Recycle Bin. ProgramData folders need an
    /// administrator and are left to you.
    pub removable: bool,
}

#[derive(Clone, Debug)]
pub struct Root {
    pub label: &'static str,
    pub path: String,
    pub removable: bool,
}

/// The four places leftovers are looked for, from Windows' known folders.
pub fn roots() -> Vec<Root> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_ProgramData, FOLDERID_RoamingAppData};
    [("Local", FOLDERID_LocalAppData, true), ("Roaming", FOLDERID_RoamingAppData, true), ("LocalLow", FOLDERID_LocalAppDataLow, true), ("ProgramData", FOLDERID_ProgramData, false)]
        .into_iter()
        .filter_map(|(label, id, removable)| Some(Root { label, path: win::known_folder(&id)?.trim_end_matches('\\').to_string(), removable }))
        .collect()
}

/// Your own app-data folders, the only ones VibeTree removes leftovers from.
pub fn user_roots() -> Vec<String> {
    roots().into_iter().filter(|r| r.removable).map(|r| r.path).collect()
}

/// What the checks need besides the disk.
pub struct Context<'a> {
    pub tree: Option<&'a Tree>,
    pub apps: &'a [App],
    /// Full paths of running programs, any case.
    pub running: &'a [String],
    /// Programs startup entries run, any case.
    pub startup: &'a [String],
    pub now: i64,
}

/// Finds the leftovers in `roots`, biggest first.
pub fn scan(roots: &[Root], cx: &Context) -> Vec<Leftover> {
    let mut keys = Keys::new(cx.apps);
    // Microsoft Store apps aren't in the Uninstall keys; their package folders name them.
    if let Some(local) = roots.iter().find(|r| r.label == "Local") {
        keys.add_store_packages(&format!("{}\\Packages", local.path));
    }
    let inside: Vec<String> = cx
        .apps
        .iter()
        .flat_map(|a| [a.location.clone(), a.icon.clone(), apps::program_of(&a.command)])
        .chain(cx.running.iter().cloned())
        .chain(cx.startup.iter().cloned())
        .map(|p| {
            let s = p.trim().trim_matches('"').replace('/', "\\");
            let s = s.strip_prefix("\\\\?\\").unwrap_or(&s);
            s.trim_end_matches('\\').to_ascii_lowercase()
        })
        .filter(|p| p.len() > 3)
        .collect();
    let cutoff = cx.now - QUIET_DAYS * 86_400;
    let mut out = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root.path) else { continue };
        for e in rd.flatten() {
            // Not followed: the metadata of a directory entry is the entry's own.
            let Ok(m) = e.metadata() else { continue };
            if !m.is_dir() || is_reparse(&m) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let path = format!("{}\\{name}", root.path);
            if denied(&name) || keys.matches(&name) {
                continue;
            }
            let pl = format!("{}\\", path.to_ascii_lowercase());
            if inside.iter().any(|p| p.starts_with(&pl) || *p == pl[..pl.len() - 1]) {
                continue;
            }
            if holds_irreplaceable(&path) {
                continue;
            }
            let Some(newest) = newest_change(&path, cutoff) else { continue };
            if newest >= cutoff {
                continue;
            }
            let (bytes, files, size_source) = size(cx.tree, &path);
            if bytes < MIN_BYTES {
                continue;
            }
            let quiet = cx.now - newest;
            out.push(Leftover {
                path,
                name,
                root: root.label,
                bytes,
                files,
                size_source,
                newest,
                confidence: if quiet > 365 * 86_400 { 2 } else { 1 },
                evidence: format!(
                    "No installed program has this name or lives in it, nothing running or starting with Windows comes from it, and nothing inside has changed since {} ({}).",
                    apps::ymd(newest),
                    rough_age(quiet)
                ),
                removable: root.removable,
            });
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out
}

fn rough_age(secs: i64) -> String {
    let days = secs / 86_400;
    if days < 60 {
        format!("{days} days ago")
    } else if days < 730 {
        format!("about {} months ago", days / 30)
    } else {
        format!("about {} years ago", days / 365)
    }
}

fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0
}

fn unix(t: std::io::Result<std::time::SystemTime>) -> i64 {
    t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

/// When something was last written to or added to, from its own metadata.
fn changed(m: &std::fs::Metadata) -> i64 {
    unix(m.modified()).max(unix(m.created()))
}

/// The newest change inside `path`, or `None` when that can't be known. Stops early at the
/// first change after `cutoff`, since one is enough to keep the folder. Always read from the
/// disk: the tree may be an old scan or an opened snapshot, and missing a recent change would
/// call a folder that is in use quiet.
fn long_path_buf(path: &str) -> std::path::PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    std::path::PathBuf::from(OsString::from_wide(&crate::win::long_path(path)))
}

fn newest_change(path: &str, cutoff: i64) -> Option<i64> {
    // The folder and what is directly in it, from the disk, so changes since the scan count.
    let lp = long_path_buf(path);
    let m = std::fs::symlink_metadata(&lp).ok()?;
    let mut newest = changed(&m);
    for e in std::fs::read_dir(&lp).ok()?.flatten() {
        newest = newest.max(e.metadata().map(|m| changed(&m)).unwrap_or(i64::MAX));
    }
    if newest >= cutoff {
        return Some(newest);
    }
    let mut left = WALK_BUDGET;
    walk_dates(&lp, cutoff, &mut left, 0, &mut newest).then_some(newest)
}

/// Raises `newest` to the newest date below `dir`. False if anything couldn't be read or the
/// budget ran out, so nothing is called quiet without every date being seen.
fn walk_dates(dir: &Path, cutoff: i64, left: &mut usize, depth: u32, newest: &mut i64) -> bool {
    if depth > 64 {
        return false;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    for e in rd {
        let Ok(e) = e else { return false };
        if *left == 0 {
            return false;
        }
        *left -= 1;
        let Ok(m) = e.metadata() else { return false };
        *newest = (*newest).max(changed(&m));
        if *newest >= cutoff {
            return true;
        }
        if m.is_dir() && !is_reparse(&m) && !walk_dates(&e.path(), cutoff, left, depth + 1, newest) {
            return false;
        }
    }
    true
}

/// Folder names, at the top of a candidate or one level down, that hold data nobody can
/// download again: crypto wallets and game saves.
const PRECIOUS_DIRS: &[&str] = &["wallets", "keystore", "saves", "savegames", "save games", "saved games"];

/// Whether `path` holds something irreplaceable near its top: a crypto wallet (`wallet*.dat`,
/// a `wallets` or `keystore` folder, a `*.wallet` folder) or game saves (`saves`,
/// `Saved\SaveGames`). Looks three levels down only, so it stays cheap. Every name at one
/// level is checked before any folder below it, so a big cache listed first can't hide a
/// wallet beside it. Anything it can't read, or more than it is willing to read, counts as
/// irreplaceable.
pub fn holds_irreplaceable(path: &str) -> bool {
    fn precious(name: &str, dir: bool) -> bool {
        let l = name.to_lowercase();
        if dir {
            PRECIOUS_DIRS.contains(&l.as_str()) || l.ends_with(".wallet")
        } else {
            l.starts_with("wallet") && l.ends_with(".dat")
        }
    }
    const MAX_FOLDERS: usize = 2_000;
    let (mut folders, mut entries) = (0usize, 0usize);
    let mut level = vec![long_path_buf(path)];
    for depth in 0..3 {
        let mut next = Vec::new();
        for dir in &level {
            folders += 1;
            if folders > MAX_FOLDERS {
                return true;
            }
            let Ok(rd) = std::fs::read_dir(dir) else { return true };
            for e in rd {
                entries += 1;
                if entries > WALK_BUDGET {
                    return true;
                }
                let Ok(e) = e else { return true };
                let Ok(m) = e.metadata() else { return true };
                if precious(&e.file_name().to_string_lossy(), m.is_dir()) {
                    return true;
                }
                if depth < 2 && m.is_dir() && !is_reparse(&m) {
                    next.push(e.path());
                }
            }
        }
        level = next;
    }
    false
}

fn size(tree: Option<&Tree>, path: &str) -> (u64, u64, &'static str) {
    if let Some(t) = tree {
        if let Some(i) = t.find_path(path).filter(|&i| !t.is_gone(i) && t.is_dir(i)) {
            return (t.alloc(i), t.files(i) as u64, "scan");
        }
    }
    let (b, n) = walk::measure(path, 0);
    (b, n, "measured")
}

// ---------- names ----------

/// Company-name words that say nothing about which program it is.
const CORP: &[&str] = &[
    "inc", "llc", "ltd", "limited", "corp", "corporation", "co", "company", "gmbh", "ag", "sa", "sro", "srl", "bv", "oy", "ab", "pty", "plc", "kk", "llp", "the", "software", "technologies", "technology",
    "foundation", "team", "project",
];

fn is_version_word(w: &str) -> bool {
    w.chars().all(|c| c.is_ascii_digit())
        || (w.len() > 1 && w.starts_with('v') && w[1..].chars().all(|c| c.is_ascii_digit()))
        || matches!(w, "x64" | "x86" | "amd64" | "arm64" | "win64" | "win32" | "bit" | "beta" | "preview")
}

/// Lowercase words, without company suffixes and without a version at the end.
fn words(s: &str) -> Vec<String> {
    let mut w: Vec<String> = s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !CORP.contains(w)).map(String::from).collect();
    // Initials like the `s r o` of `s.r.o.`.
    if w.iter().any(|x| x.chars().count() > 1) {
        w.retain(|x| x.chars().count() > 1 || x.chars().all(|c| c.is_ascii_digit()));
    }
    while w.len() > 1 && w.last().is_some_and(|x| is_version_word(x)) {
        w.pop();
    }
    w
}

/// A name reduced to what identifies it: `JetBrains s.r.o.` → `jetbrains`,
/// `Python 3.11.9` → `python`, `obs-studio` → `obsstudio`, `Python311` → `python`.
pub fn normalize(s: &str) -> String {
    let mut j: String = words(s).concat();
    let digits = j.chars().rev().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && j.len() - digits >= 3 {
        j.truncate(j.len() - digits);
    }
    j
}

/// What installed programs are called.
struct Keys {
    names: HashSet<String>,
    words: HashSet<String>,
}

impl Keys {
    fn new(apps: &[App]) -> Keys {
        let mut k = Keys { names: HashSet::new(), words: HashSet::new() };
        for a in apps {
            k.add(&a.name, &a.publisher, &a.location);
        }
        k
    }

    fn add(&mut self, name: &str, publisher: &str, location: &str) {
        let last = location.trim_end_matches('\\').rsplit('\\').next().unwrap_or("");
        for s in [name, publisher, last] {
            let n = normalize(s);
            if !n.is_empty() {
                self.names.insert(n);
            }
            self.words.extend(words(s).into_iter().filter(|w| w.len() >= 4));
        }
    }

    /// Adds the names in Store package folders, like `com.tinyspeck.slackdesktop_8wekyb3d8bbwe`.
    fn add_store_packages(&mut self, dir: &str) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            self.add_package(&n);
        }
    }

    fn add_package(&mut self, family: &str) {
        let name = family.split('_').next().unwrap_or("");
        for part in name.split('.') {
            let n = normalize(part);
            if n.len() >= 4 {
                self.names.insert(n.clone());
                self.words.insert(n);
            }
        }
    }

    /// Whether a folder name looks like an installed program's. Errs towards yes: a folder
    /// wrongly kept costs nothing, one wrongly listed could be data someone needs.
    fn matches(&self, folder: &str) -> bool {
        let f = normalize(folder);
        if f.len() < 3 {
            return true; // too short to tell
        }
        if self.names.contains(&f) || self.words.contains(&f) {
            return true;
        }
        if f.len() >= 4 && self.names.iter().any(|k| k.len() >= 4 && (k.starts_with(&f) || f.starts_with(k.as_str()))) {
            return true;
        }
        words(folder).iter().any(|w| w.len() >= 4 && (self.words.contains(w) || self.names.contains(w)))
    }
}

/// Windows' own folders, driver vendors', shared tool caches, and VibeTree's.
const DENY: &[&str] = &[
    "microsoft", "microsoftedge", "microsoft help", "microsoft onedrive", "onedrive", "packages", "programs", "temp", "tmp", "comms", "connecteddevicesplatform", "d3dscache", "windows",
    "package cache", "packagemanagement", "peerdistrepub", "placeholdertilelogofolder", "publishers", "virtualstore", "isolatedstorage", "crashdumps", "squirreltemp", "ssh", "usoprivate",
    "usoshared", "softwaredistribution", "windowsholographicdevices", "application data", "history", "temporary internet files", "desktop", "documents", "start menu", "templates",
    "favorites", "intel", "intel corporation", "nvidia", "nvidia corporation", "amd", "ati", "ati technologies", "realtek", "npm", "npm-cache", "pip", "pnpm", "pnpm-cache", "yarn", "uv",
    "go-build", "nuget", "chocolatey", "chocolateyhttpcache", "scoop", "fontconfig", "gtk-3.0", "assembly", "vibetree", "dbg", "sun", "regid", "windowsapps",
    // InstallShield keeps installers here that repair and uninstall need.
    "downloaded installations", "installshield installation information", "installer",
];

/// Folders that are never leftovers, whatever their age.
pub fn denied(name: &str) -> bool {
    let l = name.trim().to_lowercase();
    if l.is_empty() || l.starts_with('.') || l.starts_with("regid.") || is_guid(&l) || DENY.contains(&l.as_str()) {
        return true;
    }
    cleanup::tool_folders().iter().any(|(var, f)| matches!(*var, "LOCALAPPDATA" | "APPDATA") && f.eq_ignore_ascii_case(&l))
}

/// `{…}` or a bare GUID: no name to judge by.
fn is_guid(l: &str) -> bool {
    let g = l.trim_start_matches('{').trim_end_matches('}');
    g.len() == 36 && g.chars().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() })
}

// ---------- removal ----------

/// What is installed now, read straight from the Uninstall keys and the Store package
/// folders: names for [`Keys`], and install folders. Registry only, so it is quick enough to
/// read again for each removal.
fn installed_now() -> (Keys, Vec<String>) {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    let mut keys = Keys { names: HashSet::new(), words: HashSet::new() };
    let mut locations = Vec::new();
    for (hive, flags) in [(HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY), (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY), (HKEY_CURRENT_USER, KEY_READ)] {
        let Ok(root) = winreg::RegKey::predef(hive).open_subkey_with_flags("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall", flags) else { continue };
        for key in root.enum_keys().flatten() {
            let Ok(k) = root.open_subkey_with_flags(&key, flags) else { continue };
            let s = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
            let name = s("DisplayName");
            if name.trim().is_empty() {
                continue;
            }
            let location = s("InstallLocation").trim().trim_matches('"').trim_end_matches('\\').to_ascii_lowercase();
            keys.add(&name, &s("Publisher"), &location);
            if location.len() > 3 {
                locations.push(location);
            }
        }
    }
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    if let Some(local) = win::known_folder(&FOLDERID_LocalAppData) {
        keys.add_store_packages(&format!("{}\\Packages", local.trim_end_matches('\\')));
    }
    (keys, locations)
}

/// Checks, just before removal, that `path` is still a folder directly inside one of
/// `user_roots`, isn't a link or junction, isn't one VibeTree never lists, and still exists.
/// It must also still be a leftover: nothing inside changed in the last [`QUIET_DAYS`] days,
/// no program installed now matches it or lives in it, and it holds no wallet or game saves.
/// Returns it in plain form.
pub fn check_removable(path: &str, user_roots: &[String]) -> anyhow::Result<String> {
    let p = check_place(path, user_roots)?;
    let (keys, locations) = installed_now();
    check_still_leftover(&p, &keys, &locations, win::now_unix())?;
    Ok(p)
}

fn check_still_leftover(p: &str, keys: &Keys, locations: &[String], now: i64) -> anyhow::Result<()> {
    let name = p.rsplit('\\').next().unwrap_or(p);
    anyhow::ensure!(!keys.matches(name), "A program installed now has this name, so it was left alone");
    let pl = format!("{}\\", p.to_ascii_lowercase());
    anyhow::ensure!(!locations.iter().any(|l| l.starts_with(&pl) || *l == pl[..pl.len() - 1]), "A program installed now lives in it, so it was left alone");
    anyhow::ensure!(!holds_irreplaceable(p), "It holds a wallet or game saves, so it was left alone");
    let cutoff = now - QUIET_DAYS * 86_400;
    match newest_change(p, cutoff) {
        Some(n) if n < cutoff => Ok(()),
        Some(_) => anyhow::bail!("Something in it changed recently, so it may be in use again. Look again first"),
        None => anyhow::bail!("Its dates couldn't all be read, so it was left alone"),
    }
}

/// The path checks of [`check_removable`], without asking what is installed.
fn check_place(path: &str, user_roots: &[String]) -> anyhow::Result<String> {
    let p = win::plain_path(path.trim()).trim_end_matches('\\').to_string();
    anyhow::ensure!(!p.contains('/') && !p.contains('\0'), "Not a plain path");
    let (parent, name) = p.rsplit_once('\\').ok_or_else(|| anyhow::anyhow!("Not a folder in your app data"))?;
    anyhow::ensure!(!name.is_empty() && name != "." && name != ".." && !name.ends_with(['.', ' ']), "Not a folder in your app data");
    anyhow::ensure!(user_roots.iter().any(|r| r.trim_end_matches('\\').eq_ignore_ascii_case(parent)), "Not directly inside your own app-data folders");
    anyhow::ensure!(!denied(name), "VibeTree never removes this folder");
    let m = std::fs::symlink_metadata(&p).map_err(|e| anyhow::anyhow!("It isn't there anymore (error {})", e.raw_os_error().unwrap_or(0)))?;
    anyhow::ensure!(!is_reparse(&m), "It's a link to somewhere else, so it was left alone");
    anyhow::ensure!(m.is_dir(), "It isn't a folder anymore");
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, publisher: &str, location: &str) -> App {
        App {
            id: String::new(),
            name: name.into(),
            publisher: publisher.into(),
            version: String::new(),
            installed: String::new(),
            location: location.into(),
            bytes: 0,
            size_source: "unknown",
            kind: "Win32",
            command: String::new(),
            mode: "needs",
            method: String::new(),
            machine: false,
            last_used: 0,
            confidence: 0,
            evidence: String::new(),
            icon: String::new(),
        }
    }

    #[test]
    fn normalises_names() {
        assert_eq!(normalize("JetBrains s.r.o."), "jetbrains");
        assert_eq!(normalize("Python 3.11.9"), "python");
        assert_eq!(normalize("Python311"), "python");
        assert_eq!(normalize("obs-studio"), "obsstudio");
        assert_eq!(normalize("OBS Studio"), "obsstudio");
        assert_eq!(normalize("Adobe Inc."), "adobe");
        assert_eq!(normalize("7-Zip"), "7zip");
        assert_eq!(normalize("Blender Foundation"), "blender");
        assert_eq!(normalize("Foo (x64) v2"), "foo");
    }

    #[test]
    fn matches_installed_programs() {
        let apps = [
            app("Zoom Workplace", "Zoom Video Communications, Inc.", ""),
            app("Microsoft Teams", "Microsoft Corporation", ""),
            app("Mozilla Firefox (x64 en-US)", "Mozilla", r"C:\Program Files\Mozilla Firefox"),
            app("OBS Studio", "OBS Project", r"C:\Program Files\obs-studio"),
            app("Python 3.11.9 (64-bit)", "Python Software Foundation", ""),
            app("Some Tool", "Acme Widgets GmbH", r"C:\Tools\WidgetWorks\"),
        ];
        let k = Keys::new(&apps);
        for f in ["Zoom", "Teams", "Mozilla", "Mozilla Firefox", "obs-studio", "Python", "Python311", "Acme", "WidgetWorks", "acme-widgets", "x"] {
            assert!(k.matches(f), "{f} should match an installed program");
        }
        for f in ["OldGameStudio", "Spotify", "Discord", "Qwertyuiop"] {
            assert!(!k.matches(f), "{f} shouldn't match");
        }
    }

    #[test]
    fn store_apps_count_as_installed() {
        let mut k = Keys::new(&[]);
        assert!(!k.matches("Slack"));
        k.add_package("com.tinyspeck.slackdesktop_8yrtsj140pw4g");
        assert!(k.matches("Slack"));
        assert!(k.matches("slack"));
        assert!(denied("Downloaded Installations"));
    }

    #[test]
    fn deny_list() {
        for f in ["Microsoft", "Packages", "Programs", "Temp", "D3DSCache", "Package Cache", "regid.1991-06.com.microsoft", "ssh", "NVIDIA Corporation", "npm-cache", "pip", "go-build", "VibeTree", ".cache", "{11111111-2222-3333-4444-555555555555}", "ms-playwright"] {
            assert!(denied(f), "{f}");
        }
        assert!(!denied("SomeOldApp"));
        assert!(!denied("Spotify"), "app data from the browsers & chat pack can be a leftover");
    }

    /// A temp folder standing in for AppData. Removed afterwards.
    #[test]
    fn finds_quiet_unclaimed_folders() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("vt-leftovers-{}-{nanos}", std::process::id()));
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _d = Dir(root.clone());
        let now = win::now_unix();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(400 * 86_400);
        let age = |p: &Path, dir: bool| {
            let f = if dir { std::fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(p).unwrap() } else { std::fs::OpenOptions::new().write(true).open(p).unwrap() };
            f.set_times(std::fs::FileTimes::new().set_modified(old).set_accessed(old).set_created(old)).unwrap();
        };
        let make = |name: &str, bytes: usize, make_old: bool| {
            let d = root.join(name);
            std::fs::create_dir_all(d.join("sub")).unwrap();
            let f = d.join("sub").join("data.bin");
            std::fs::write(&f, vec![7u8; bytes]).unwrap();
            if make_old {
                age(&f, false);
                age(&d.join("sub"), true);
                age(&d, true);
            }
        };
        make("OldToolX", 2 << 20, true);
        make("FreshTool", 2 << 20, false);
        make("SmallOld", 1000, true);
        make("Spotify", 2 << 20, true);
        make("RunsFromHere", 2 << 20, true);
        make("Microsoft", 2 << 20, true);
        make("OldWalletApp", 2 << 20, true);
        std::fs::create_dir_all(root.join("OldWalletApp").join("wallets")).unwrap();
        age(&root.join("OldWalletApp").join("wallets"), true);
        age(&root.join("OldWalletApp"), true);
        make("OldGame", 2 << 20, true);
        std::fs::create_dir_all(root.join("OldGame").join("Saved").join("SaveGames")).unwrap();
        age(&root.join("OldGame").join("Saved").join("SaveGames"), true);
        age(&root.join("OldGame").join("Saved"), true);
        age(&root.join("OldGame"), true);
        let apps = [app("Spotify", "Spotify AB", "")];
        let running = [root.join("RunsFromHere").join("x.exe").to_string_lossy().into_owned()];
        let cx = Context { tree: None, apps: &apps, running: &running, startup: &[], now };
        let roots = [Root { label: "Local", path: root.to_string_lossy().into_owned(), removable: true }];
        let found = scan(&roots, &cx);
        assert_eq!(found.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["OldToolX"]);
        let l = &found[0];
        assert!(l.bytes >= 2 << 20 && l.size_source == "measured" && l.confidence == 2 && l.removable);
        assert!(now - l.newest > 399 * 86_400, "dates come from inside");

        let user = [root.to_string_lossy().into_owned()];
        // Something new inside keeps it, and removal is refused until it is quiet again.
        let new = root.join("OldToolX").join("sub").join("new.txt");
        std::fs::write(&new, b"x").unwrap();
        assert!(scan(&roots, &cx).is_empty());
        assert!(check_removable(&l.path, &user).is_err(), "changed recently");
        std::fs::remove_file(&new).unwrap();
        age(&root.join("OldToolX").join("sub"), true);
        age(&root.join("OldToolX"), true);

        // A program installed since the list was made keeps it too.
        let place = check_place(&l.path, &user).unwrap();
        assert!(check_still_leftover(&place, &Keys::new(&[app("OldToolX", "", "")]), &[], now).is_err());
        assert!(check_still_leftover(&place, &Keys::new(&[]), &[format!("{}\\bin", place.to_ascii_lowercase())], now).is_err());
        assert!(check_still_leftover(&place, &Keys::new(&[]), &[], now).is_ok());
        assert!(check_still_leftover(&root.join("OldWalletApp").to_string_lossy(), &Keys::new(&[]), &[], now).is_err(), "wallets kept");
        // A big folder listed first doesn't use up the look before the wallet beside it.
        let big = root.join("BigFirst");
        std::fs::create_dir_all(big.join("aaa")).unwrap();
        for k in 0..6_000 {
            std::fs::write(big.join("aaa").join(format!("{k}.tmp")), b"").unwrap();
        }
        std::fs::write(big.join("wallet.dat"), b"x").unwrap();
        assert!(holds_irreplaceable(&big.to_string_lossy()));
        assert!(!holds_irreplaceable(&root.join("OldToolX").to_string_lossy()));

        let ok = check_removable(&l.path, &user).unwrap();
        assert!(ok.eq_ignore_ascii_case(&l.path));
        assert!(check_removable(&root.join("OldToolX").join("sub").to_string_lossy(), &user).is_err(), "only direct children");
        assert!(check_removable(&root.join("Gone").to_string_lossy(), &user).is_err(), "must exist");
        assert!(check_removable(&root.join("Microsoft").to_string_lossy(), &user).is_err(), "never Windows' own");
        assert!(check_removable(&format!("{}\\..", root.join("OldToolX").display()), &user).is_err());
        assert!(check_removable(&root.join("OldToolX").to_string_lossy(), &[r"C:\Elsewhere".into()]).is_err());
    }
}
