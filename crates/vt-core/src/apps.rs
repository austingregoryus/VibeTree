//! Installed programs: inventory, silent-uninstall commands, and last-used evidence.
//!
//! Inventory comes from the Uninstall keys (HKLM 64-bit, HKLM 32-bit, HKCU). Hidden
//! components, updates and child entries are filtered out the way Windows Settings does.
//!
//! "Last used" has no reliable source on Windows without admin rights. We use
//! UserAssist (Explorer launches, readable by the user) and the main exe's last-access
//! time, and say how sure we are. When UserAssist has stopped recording, we say that
//! instead of calling everything unused.

use std::collections::HashMap;

use serde::Serialize;
use winreg::enums::*;
use winreg::RegKey;

use crate::model::Tree;

#[derive(Serialize, Clone, Debug)]
pub struct App {
    /// Stable id: hive + view + key name.
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// yyyy-mm-dd when known.
    pub installed: String,
    pub location: String,
    /// Bytes on disk: from a scan of the install folder when available, else the vendor's estimate.
    pub bytes: u64,
    pub size_source: &'static str,
    pub kind: &'static str,
    /// The command VibeTree will run.
    pub command: String,
    /// "silent": runs unattended; "needs": opens its own window and needs clicks.
    pub mode: &'static str,
    pub method: String,
    pub machine: bool,
    /// Unix seconds of the newest evidence of use, 0 if none.
    pub last_used: i64,
    /// 0 none, 1 low, 2 medium, 3 high.
    pub confidence: u8,
    pub evidence: String,
    pub icon: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Tracking {
    /// True when UserAssist has recorded a launch in the last 14 days.
    pub userassist_alive: bool,
    pub userassist_newest: i64,
    pub note: String,
}

pub fn list(tree: Option<&Tree>, now: i64) -> (Vec<App>, Tracking) {
    let ua = userassist();
    let newest = ua.values().map(|e| e.1).max().unwrap_or(0);
    let alive = newest > now - 14 * 86_400;
    let tracking = Tracking {
        userassist_alive: alive,
        userassist_newest: newest,
        note: if alive {
            "Windows is recording app launches.".into()
        } else if newest > 0 {
            "Windows stopped recording app launches on this PC (Settings → Privacy → General → \"Let Windows improve Start and search results by tracking app launches\"). Last-used dates are less reliable.".into()
        } else {
            "Windows isn't recording app launches on this PC. Last-used dates are estimates.".into()
        },
    };

    let mut apps = Vec::new();
    let sources = [
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY, "HKLM64", true),
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY, "HKLM32", true),
        (HKEY_CURRENT_USER, KEY_READ, "HKCU", false),
    ];
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (hive, flags, tag, machine) in sources {
        let Ok(root) = RegKey::predef(hive).open_subkey_with_flags("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall", flags) else { continue };
        for key in root.enum_keys().flatten() {
            let Ok(k) = root.open_subkey_with_flags(&key, flags) else { continue };
            let s = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
            let d = |n: &str| k.get_value::<u32, _>(n).unwrap_or(0);
            let name = s("DisplayName");
            if name.trim().is_empty() || d("SystemComponent") == 1 || !s("ParentKeyName").is_empty() {
                continue;
            }
            let rt = s("ReleaseType").to_ascii_lowercase();
            if rt.contains("update") || rt.contains("hotfix") || rt == "security update" {
                continue;
            }
            let uninstall = s("UninstallString");
            let quiet = s("QuietUninstallString");
            let msi = d("WindowsInstaller") == 1 && key.starts_with('{');
            if uninstall.is_empty() && !msi {
                continue;
            }
            // Same product registered in both views: keep one.
            let dedupe = format!("{}|{}", name.to_ascii_lowercase(), s("DisplayVersion"));
            if seen.contains_key(&dedupe) {
                continue;
            }
            let location = s("InstallLocation").trim_matches('"').trim_end_matches('\\').to_string();
            let raw_icon = s("DisplayIcon");
            let icon = match raw_icon.rsplit_once(',') {
                Some((head, tail)) if tail.trim().parse::<i32>().is_ok() => head,
                _ => raw_icon.as_str(),
            }
            .trim()
            .trim_matches('"')
            .to_string();
            let (kind, command, mode, method) = plan(&key, msi, &uninstall, &quiet);
            let (bytes, size_source) = size_of(tree, &location, d("EstimatedSize") as u64 * 1024);
            let (last_used, confidence, evidence) = last_used(&ua, alive, &location, &icon, &name, now);
            let installed = fmt_install_date(&s("InstallDate")).or_else(|| folder_date(&location)).unwrap_or_default();
            seen.insert(dedupe, apps.len());
            apps.push(App {
                id: format!("{tag}\\{key}"),
                name: name.trim().to_string(),
                publisher: s("Publisher").trim().to_string(),
                version: s("DisplayVersion"),
                installed,
                location,
                bytes,
                size_source,
                kind,
                command,
                mode,
                method,
                machine,
                last_used,
                confidence,
                evidence,
                icon,
            });
        }
    }
    discard_bulk_touches(&mut apps, alive);
    apps.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    (apps, tracking)
}

/// Antivirus scans, indexers and updaters touch many programs within the same minute.
/// A last-access time shared by several apps is that, not use.
fn discard_bulk_touches(apps: &mut [App], alive: bool) {
    let mut per_minute: HashMap<i64, usize> = HashMap::new();
    for a in apps.iter().filter(|a| a.confidence == 1 && a.last_used > 0) {
        *per_minute.entry(a.last_used / 60).or_default() += 1;
    }
    for a in apps.iter_mut().filter(|a| a.confidence == 1 && a.last_used > 0) {
        if per_minute.get(&(a.last_used / 60)).copied().unwrap_or(0) >= 3 {
            a.evidence = format!(
                "Its last-access time ({}) was set by something that touched many programs at once, so it says nothing about use.{}",
                ymd(a.last_used),
                if alive { "" } else { " Windows isn't recording app launches on this PC." }
            );
            a.last_used = 0;
            a.confidence = 0;
        }
    }
}

/// Works out how to remove an entry without a person clicking through it.
fn plan(key: &str, msi: bool, uninstall: &str, quiet: &str) -> (&'static str, String, &'static str, String) {
    let (uninstall, quiet) = (&quote_program(uninstall), &quote_program(quiet));
    let lower = uninstall.to_ascii_lowercase();
    if msi || lower.contains("msiexec") {
        let code = if key.starts_with('{') { key.to_string() } else { extract_guid(uninstall).unwrap_or_default() };
        if !code.is_empty() {
            return ("MSI", format!("\"{}\\msiexec.exe\" /x {code} /qb- /norestart", crate::win::system_dir()), "silent", format!("msiexec /x {code} /qb"));
        }
    }
    if !quiet.is_empty() {
        return (installer_kind(&lower), quiet.to_string(), "silent", "Vendor's quiet uninstall".into());
    }
    let exe = program_of(uninstall).to_ascii_lowercase();
    let file = exe.rsplit('\\').next().unwrap_or("");
    if file.starts_with("unins") && file.ends_with(".exe") {
        return ("Inno Setup", format!("{uninstall} /VERYSILENT /SUPPRESSMSGBOXES /NORESTART"), "silent", "Inno /VERYSILENT".into());
    }
    if file == "update.exe" && lower.contains("--uninstall") {
        return ("Squirrel", format!("{uninstall} -s"), "silent", "Squirrel --uninstall -s".into());
    }
    if lower.starts_with("steam://") || lower.contains("steam.exe") {
        return ("Steam", uninstall.to_string(), "needs", "Steam asks you to confirm".into());
    }
    if file.contains("uninst") && !lower.contains(" /s") {
        // Most NSIS uninstallers accept /S. Not all do, so these run after the sure ones.
        return ("NSIS", format!("{uninstall} /S"), "silent", "NSIS /S".into());
    }
    (installer_kind(&lower), uninstall.to_string(), "needs", "Opens the app's own uninstaller".into())
}

fn installer_kind(lower: &str) -> &'static str {
    if lower.contains("msiexec") {
        "MSI"
    } else if lower.contains("unins0") {
        "Inno Setup"
    } else if lower.contains("update.exe") {
        "Squirrel"
    } else {
        "Win32"
    }
}

fn extract_guid(s: &str) -> Option<String> {
    let a = s.find('{')?;
    let b = s[a..].find('}')? + a;
    let g = &s[a..=b];
    (g.len() == 38).then(|| g.to_string())
}

/// The program part of a command line: `"C:\x y\a.exe" /a` → `C:\x y\a.exe`.
/// Quotes the program in a command line that has no quotes. Windows would otherwise try
/// shorter paths first: `C:\Program.exe` for `C:\Program Files\App\uninstall.exe`.
pub fn quote_program(cmd: &str) -> String {
    let c = cmd.trim();
    if c.starts_with('"') {
        return c.to_string();
    }
    let prog = program_of(c);
    if !prog.contains(' ') {
        return c.to_string();
    }
    format!("\"{prog}\"{}", &c[prog.len()..])
}

pub fn program_of(cmd: &str) -> String {
    let c = cmd.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = c.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(".exe") {
        let end = pos + rel + 4;
        if matches!(c.as_bytes().get(end), None | Some(b' ' | b'\t')) {
            return c[..end].to_string();
        }
        pos = end;
    }
    c.split(' ').next().unwrap_or("").to_string()
}

fn size_of(tree: Option<&Tree>, location: &str, estimate: u64) -> (u64, &'static str) {
    if !location.is_empty() && location.len() > 3 {
        if let Some(t) = tree {
            if let Some(i) = t.find_path(location) {
                if t.is_dir(i) && !t.is_gone(i) {
                    return (t.alloc(i), "scan");
                }
            }
        }
    }
    (estimate, if estimate > 0 { "estimate" } else { "unknown" })
}

fn fmt_install_date(s: &str) -> Option<String> {
    let s = s.trim();
    if s.len() != 8 || !s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // Some installers write garbage here (e.g. 20253607); fall back to the folder date then.
    let (y, m, d): (u32, u32, u32) = (s[0..4].parse().ok()?, s[4..6].parse().ok()?, s[6..8].parse().ok()?);
    ((1990..=2100).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)).then(|| format!("{y:04}-{m:02}-{d:02}"))
}

fn folder_date(location: &str) -> Option<String> {
    if location.is_empty() {
        return None;
    }
    let m = std::fs::metadata(location).ok()?;
    let t = m.created().or_else(|_| m.modified()).ok()?;
    let secs = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    Some(ymd(secs))
}

pub fn ymd(unix: i64) -> String {
    // Civil-from-days (Howard Hinnant).
    let z = unix.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}")
}

// ---- last used ----

/// Lower-cased exe path → (run count, last run unix seconds).
fn userassist() -> HashMap<String, (u32, i64)> {
    let mut out = HashMap::new();
    let Ok(ua) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist") else { return out };
    let folders = known_folders();
    for guid in ua.enum_keys().flatten() {
        let Ok(count) = ua.open_subkey(format!("{guid}\\Count")) else { continue };
        for (name, val) in count.enum_values().flatten() {
            let bytes = val.bytes;
            if bytes.len() < 68 {
                continue;
            }
            let runs = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            let ft = i64::from_le_bytes(bytes[60..68].try_into().unwrap());
            let last = crate::model::filetime_to_unix(ft);
            if last <= 0 {
                continue;
            }
            let mut path = rot13(&name);
            for (g, real) in &folders {
                if path.len() >= g.len() && path[..g.len()].eq_ignore_ascii_case(g) {
                    path = format!("{real}{}", &path[g.len()..]);
                    break;
                }
            }
            let key = path.to_ascii_lowercase();
            let e = out.entry(key).or_insert((0, 0));
            e.0 += runs;
            e.1 = e.1.max(last);
        }
    }
    out
}

fn known_folders() -> Vec<(String, String)> {
    let env = |v: &str| std::env::var(v).unwrap_or_default();
    let sysroot = env("SystemRoot");
    vec![
        ("{6D809377-6AF0-444B-8957-A3773F02200E}".into(), env("ProgramW6432").replace("\\\\", "\\")),
        ("{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}".into(), env("ProgramFiles(x86)")),
        ("{F38BF404-1D43-42F2-9305-67DE0B28FC23}".into(), sysroot.clone()),
        ("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}".into(), format!("{sysroot}\\System32")),
        ("{D65231B0-B2F1-4857-A4CE-A8E7C6EA7D27}".into(), format!("{sysroot}\\SysWOW64")),
        ("{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}".into(), env("LOCALAPPDATA")),
        ("{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}".into(), env("APPDATA")),
        ("{62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}".into(), env("ProgramData")),
    ]
}

fn rot13(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'a'..='z' => (((c as u8 - b'a') + 13) % 26 + b'a') as char,
            'A'..='Z' => (((c as u8 - b'A') + 13) % 26 + b'A') as char,
            _ => c,
        })
        .collect()
}

fn last_used(ua: &HashMap<String, (u32, i64)>, alive: bool, location: &str, icon: &str, name: &str, now: i64) -> (i64, u8, String) {
    let loc = location.to_ascii_lowercase();
    let icon_l = icon.to_ascii_lowercase();
    let mut best: i64 = 0;
    let mut runs = 0u32;
    for (path, &(r, t)) in ua {
        let hit = (!loc.is_empty() && loc.len() > 3 && path.starts_with(&loc) && path.as_bytes().get(loc.len()) == Some(&b'\\'))
            || (!icon_l.is_empty() && icon_l.ends_with(".exe") && *path == icon_l);
        if hit {
            runs += r;
            if t > best {
                best = t;
            }
        }
    }
    if best > 0 {
        let conf = if alive { 3 } else { 2 };
        return (best, conf, format!("Started from Start, the taskbar or Explorer · {runs} launches recorded{}", if alive { "" } else { " · recording has since stopped" }));
    }
    // Weak fallback: last access time of the main exe.
    let exe = if icon_l.ends_with(".exe") { icon.to_string() } else { String::new() };
    if !exe.is_empty() {
        if let Ok(m) = std::fs::metadata(&exe) {
            if let Ok(a) = m.accessed() {
                let secs = a.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
                if secs > 0 && secs <= now + 86_400 {
                    return (secs, 1, format!("{} was last opened or read on this date. Scanners and updaters also do this, so treat it as a rough upper bound.", exe.rsplit('\\').next().unwrap_or(name)));
                }
            }
        }
    }
    if alive {
        (0, 1, "No launch recorded since Windows started tracking. It may run in the background or from a command line.".into())
    } else {
        (0, 0, "Unknown. Windows isn't recording app launches on this PC.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_commands() {
        let (k, c, m, _) = plan("{11111111-2222-3333-4444-555555555555}", true, "MsiExec.exe /I{11111111-2222-3333-4444-555555555555}", "");
        assert_eq!((k, m), ("MSI", "silent"));
        assert!(c.contains("/x {11111111-2222-3333-4444-555555555555}"));
        let (k, c, ..) = plan("Foo_is1", false, "\"C:\\Program Files\\Foo\\unins000.exe\"", "");
        assert_eq!(k, "Inno Setup");
        assert!(c.ends_with("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"));
        let (k, _, m, _) = plan("Bar", false, "C:\\Bar\\Bar.exe --remove", "");
        assert_eq!((k, m), ("Win32", "needs"));
        let (_, c, m, _) = plan("Baz", false, "x.exe", "\"C:\\Baz\\uninstall.exe\" /quiet");
        assert_eq!((c.as_str(), m), ("\"C:\\Baz\\uninstall.exe\" /quiet", "silent"));
        let (_, c, ..) = plan("Qux_is1", false, "D:\\Games\\My App\\unins000.exe", "");
        assert!(c.starts_with("\"D:\\Games\\My App\\unins000.exe\" /VERYSILENT"), "{c}");
        let (_, c, ..) = plan("{11111111-2222-3333-4444-555555555555}", true, "", "");
        assert!(c.starts_with('"') && c.contains("\\msiexec.exe\" /x"), "{c}");
    }

    #[test]
    fn helpers() {
        assert_eq!(program_of("\"C:\\a b\\u.exe\" /x"), "C:\\a b\\u.exe");
        assert_eq!(program_of("C:\\a b\\u.exe /x"), "C:\\a b\\u.exe");
        assert_eq!(quote_program("C:\\a b\\u.exe /x"), "\"C:\\a b\\u.exe\" /x");
        assert_eq!(quote_program("C:\\ab\\u.exe /x"), "C:\\ab\\u.exe /x");
        assert_eq!(rot13("P:\\Hfref"), "C:\\Users");
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(1_790_000_000), "2026-09-21");
        assert_eq!(fmt_install_date("20240115").unwrap(), "2024-01-15");
    }
}
