//! Places VibeTree refuses to delete, whatever the user selected.
//!
//! Two lists. [`refusal`] is for things the user picks from a scan (the Recycle Bin): it
//! stops Windows itself, the folders a profile is made of, files Windows holds open, and
//! any folder that holds one of those.
//! [`never_empty`] is for cleanup rules: a rule may only empty a cache, so it also refuses any
//! folder that holds one of those places, and stores that look like caches but aren't.

use std::sync::OnceLock;

use crate::cleanup::expand;
use crate::win;

struct Places {
    /// These folders and everything in them.
    inside: Vec<(String, &'static str)>,
    /// Only these folders themselves; what is in them is the user's to choose.
    exact: Vec<(String, &'static str)>,
}

const WINDOWS: &str = "Part of Windows";
const PROFILE: &str = "One of the main folders of a user account";
const PROGRAMS: &str = "Holds installed programs. Uninstall them in Apps instead";
const RECORDS: &str = "Windows and installers need it to update, repair or remove programs";

/// Lower case, `\` only, no `\\?\` and no trailing `\`.
fn key(p: &str) -> String {
    win::plain_path(p).replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether `path` is `folder` or inside it. Both as [`key`] gives them.
fn within(path: &str, folder: &str) -> bool {
    path == folder || (path.starts_with(folder) && path.as_bytes().get(folder.len()) == Some(&b'\\'))
}

fn places() -> &'static Places {
    static P: OnceLock<Places> = OnceLock::new();
    P.get_or_init(|| {
        let list = |v: &[(&str, &'static str)]| -> Vec<(String, &'static str)> { v.iter().filter_map(|(p, why)| Some((key(&expand(p)?), *why))).filter(|(p, _)| p.len() > 2).collect() };
        Places {
            inside: list(&[
                ("%SystemRoot%", WINDOWS),
                ("%ProgramFiles%\\WindowsApps", "Holds Microsoft Store apps. Uninstall them in Apps instead"),
                ("%ProgramFiles%\\Common Files", PROGRAMS),
                ("%ProgramFiles(x86)%\\Common Files", PROGRAMS),
                // Visual Studio's install records (`_Instances`) are in here with its package
                // cache; without them Visual Studio can't be found, updated or removed.
                ("%ProgramData%\\Microsoft\\VisualStudio\\Packages", RECORDS),
                ("%ProgramData%\\Package Cache", RECORDS),
            ]),
            exact: list(&[
                ("%ProgramFiles%", PROGRAMS),
                ("%ProgramFiles(x86)%", PROGRAMS),
                ("%ProgramData%", "Holds the settings and data of installed programs"),
                ("%ProgramData%\\Microsoft", WINDOWS),
                ("%ProgramData%\\Microsoft\\Windows", WINDOWS),
                ("%USERPROFILE%\\AppData", PROFILE),
                ("%USERPROFILE%\\AppData\\LocalLow", PROFILE),
                ("%LOCALAPPDATA%", PROFILE),
                ("%LOCALAPPDATA%\\Microsoft", PROFILE),
                ("%LOCALAPPDATA%\\Packages", PROFILE),
                ("%LOCALAPPDATA%\\Programs", PROGRAMS),
                ("%APPDATA%", PROFILE),
                ("%APPDATA%\\Microsoft", PROFILE),
                ("%USERPROFILE%\\Documents", PROFILE),
                ("%USERPROFILE%\\Desktop", PROFILE),
                ("%USERPROFILE%\\Downloads", PROFILE),
                ("%USERPROFILE%\\Pictures", PROFILE),
                ("%USERPROFILE%\\Videos", PROFILE),
                ("%USERPROFILE%\\Music", PROFILE),
            ]),
        }
    })
}

/// Names at the top of a drive that Windows owns, on every drive.
fn drive_item(name: &str) -> Option<&'static str> {
    match name {
        "pagefile.sys" | "swapfile.sys" => Some("Windows' memory file. Cleanup, Windows features shows how to shrink it"),
        "hiberfil.sys" => Some("The hibernation file. Turn it off in Cleanup, Windows features"),
        "system volume information" => Some("Holds restore points. Cleanup, Windows features shows how to shrink them"),
        "$recycle.bin" => Some("This is the Recycle Bin. Empty it in Cleanup, System"),
        "bootmgr" | "bootnxt" | "boot" | "efi" | "recovery" | "documents and settings" => Some("Windows needs it to start or repair itself"),
        "windows" => Some(WINDOWS),
        "users" => Some("Holds every user account"),
        n if n.starts_with('$') => Some(WINDOWS),
        _ => None,
    }
}

/// Why `path` can't be moved to the Recycle Bin, or `None` if it can.
pub fn refusal(path: &str) -> Option<&'static str> {
    let k = key(path);
    let segs: Vec<&str> = k.split('\\').collect();
    // Windows drops a trailing dot or space from a name, so asking it to remove `a.` removes `a`.
    if segs.iter().any(|s| s.ends_with(['.', ' '])) {
        return Some("Its name ends in a dot or a space, which Windows can mistake for another file");
    }
    if k.as_bytes().get(1) == Some(&b':') {
        match segs[..] {
            [_] => return Some("A whole drive"),
            [_, top] => {
                if let Some(why) = drive_item(top) {
                    return Some(why);
                }
            }
            [_, "users", _] => return Some(PROFILE),
            // Restore points, the Recycle Bin's own files and the boot files, not just their folder.
            [_, top @ ("system volume information" | "$recycle.bin" | "boot" | "efi" | "recovery"), ..] => return drive_item(top),
            _ => {}
        }
    }
    let p = places();
    // Removing a folder removes what is in it, so one that holds such a place is refused too.
    p.inside.iter().find(|(f, _)| within(&k, f)).or_else(|| p.inside.iter().chain(&p.exact).find(|(f, _)| within(f, &k))).map(|&(_, why)| why)
}

/// Why a cleanup rule must not empty `path`, or `None` if it may. Rules do empty some folders
/// inside Windows (its temp folder, say), so being inside Windows is not refused here.
pub fn never_empty(path: &str) -> Option<&'static str> {
    let k = key(path);
    let p = places();
    let windows = key(&win::windows_dir());
    if within(&windows, &k) || k == format!("{windows}\\system32") {
        return Some(WINDOWS);
    }
    // An environment variable can point a rule anywhere, so a folder that merely contains one of
    // these places is as wrong as the place itself.
    if let Some((_, why)) = p.inside.iter().chain(&p.exact).find(|(f, _)| within(f, &k)) {
        return Some(why);
    }
    p.inside.iter().filter(|(f, _)| *f != windows).find(|(f, _)| within(&k, f)).map(|&(_, why)| why)
}

/// Folder names that mark what is inside as installed software rather than someone's project.
const INSTALLED: &[&str] = &["appdata", "program files", "program files (x86)", "programdata", "windowsapps", "steamapps", "scoop", "nvm4w"];

/// Whether `path` is inside installed software: program folders, app data, an app's bundled
/// code, or a tool's own dot-folder in a profile (`~\.vscode\extensions`). A `node_modules`
/// there is part of the program, and nothing rebuilds it.
pub fn is_installed_software(path: &str) -> bool {
    let k = key(path);
    let segs: Vec<&str> = k.split('\\').collect();
    segs.iter().any(|s| INSTALLED.contains(s))
        || segs.windows(2).any(|w| w == ["resources", "app"])
        || matches!(segs[..], [_, "users", _, dot, _, ..] if dot.starts_with('.'))
        // The profile may not be under Users (a relocated one).
        || expand("%USERPROFILE%").map(|h| key(&h)).is_some_and(|h| within(&k, &h) && k[h.len()..].starts_with("\\.") && k[h.len() + 1..].contains('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_places_are_refused() {
        let win = win::windows_dir();
        for p in ["C:\\", "C:", "D:\\pagefile.sys", "C:\\hiberfil.sys", "C:\\Users", "C:\\Users\\someone", "C:\\Users\\someone\\", "D:\\System Volume Information\\x", "C:\\$MFT", "c:/users", "D:\\a\\b.", "D:\\a \\b"] {
            assert!(refusal(p).is_some(), "{p}");
        }
        assert!(refusal(&win).is_some());
        assert!(refusal(&format!("\\\\?\\{win}\\System32\\drivers")).is_some());
        for p in ["%LOCALAPPDATA%", "%USERPROFILE%\\Documents", "%ProgramFiles%", "%ProgramData%\\Package Cache\\x", "%ProgramData%\\Microsoft\\VisualStudio"] {
            assert!(refusal(&expand(p).unwrap()).is_some(), "{p}");
        }
    }

    #[test]
    fn ordinary_places_are_allowed() {
        for p in ["C:\\Users\\someone\\Videos\\a.mp4", "D:\\Games", "C:\\WindowsOld", "D:\\work\\users\\x", "\\\\nas\\media\\a", "D:\\work\\pagefile.sys"] {
            assert_eq!(refusal(p), None, "{p}");
        }
        for p in ["%LOCALAPPDATA%\\SomeApp", "%USERPROFILE%\\Documents\\old", "%ProgramFiles%\\Some Game"] {
            assert_eq!(refusal(&expand(p).unwrap()), None, "{p}");
        }
    }

    #[test]
    fn rules_never_empty_records_or_parents() {
        for p in ["%ProgramData%\\Microsoft\\VisualStudio\\Packages", "%ProgramData%\\Microsoft\\VisualStudio\\Packages\\_Instances", "%ProgramData%\\Microsoft\\VisualStudio", "%ProgramData%\\Package Cache", "%USERPROFILE%", "%SystemDrive%\\Users", "%SystemRoot%"] {
            assert!(never_empty(&expand(p).unwrap()).is_some(), "{p}");
        }
        for p in ["%SystemRoot%\\Temp", "%LOCALAPPDATA%\\npm-cache", "%ProgramData%\\Microsoft\\Windows\\WER\\ReportQueue"] {
            assert_eq!(never_empty(&expand(p).unwrap()), None, "{p}");
        }
    }

    #[test]
    fn installed_software_is_not_a_project() {
        for p in [
            "C:\\Users\\a\\AppData\\Roaming\\npm\\node_modules\\x\\node_modules",
            "C:\\Program Files\\nodejs\\node_modules\\npm\\node_modules",
            "C:\\Users\\a\\.vscode\\extensions\\x\\node_modules",
            "D:\\Apps\\Editor\\resources\\app\\node_modules",
            "D:\\SteamLibrary\\steamapps\\common\\g\\node_modules",
        ] {
            assert!(is_installed_software(p), "{p}");
        }
        for p in ["C:\\Projects\\app\\node_modules", "C:\\Users\\a\\code\\.hidden\\node_modules", "C:\\Users\\a\\source\\app\\target", "D:\\.work\\app\\node_modules"] {
            assert!(!is_installed_software(p), "{p}");
        }
    }
}
