//! A small log file for the app: `%LOCALAPPDATA%\VibeTree\vibetree.log`.
//!
//! It records what helps explain a problem afterwards: when the app started, errors shown to
//! the user, admin helper jobs that failed (with the reason the helper gave), panics, and
//! one summary line per scan, cleanup and uninstall batch. It never records what a scan
//! found: every message goes through [`redact`], which replaces paths with `<path>`, except
//! paths to VibeTree's own job folders, which are shortened instead.
//!
//! Past 1 MiB the file moves to `vibetree.1.log` (replacing the previous one), so the log
//! never takes more than about 2 MiB. If it can't be moved, logging stops at 2 MiB instead;
//! the log is never truncated. Only the UI process writes here; the elevated helper modes
//! report through the broker instead (see `elevate.rs`).
//!
//! A UI started with "Run as administrator" logs to [`crate::elevate::admin_dir`] instead,
//! which only administrators can change. Anything running as the user could plant a link at
//! `%LOCALAPPDATA%\VibeTree\vibetree.log` and turn an elevated append into a write elsewhere.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const MAX_BYTES: u64 = 1024 * 1024;

static LOCK: Mutex<()> = Mutex::new(());

pub fn info(msg: impl AsRef<str>) {
    write("INFO ", msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    write("WARN ", msg.as_ref());
}

pub fn error(msg: impl AsRef<str>) {
    write("ERROR", msg.as_ref());
}

/// Where the log lives, or `None` when an elevated UI has no admin-only folder to put it in.
pub fn path() -> Option<PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        let dir = if vt_core::win::is_elevated() { crate::elevate::admin_dir().ok()? } else { crate::elevate::app_dir() };
        Some(dir.join("vibetree.log"))
    })
    .clone()
}

/// Logs panics (message and source location) before the default handler runs.
pub fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        error(format!("panic: {info}"));
        default(info);
    }));
}

fn write(level: &str, msg: &str) {
    let Some(p) = path() else { return };
    let line = format!("{}  {level}  {}\r\n", now(), redact(msg).replace(['\r', '\n'], " "));
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    append(&p, &line);
}

/// Appends `line` to the log at `p`, first moving a full log aside. If that fails, keeps
/// appending until the log is twice the limit, then drops lines.
fn append(p: &std::path::Path, line: &str) {
    let len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if len > MAX_BYTES && std::fs::rename(p, p.with_file_name("vibetree.1.log")).is_err() && len > 2 * MAX_BYTES {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Local time as `2026-10-25 13:03:12.345`.
fn now() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// Replaces every path in `s` with `<path>`, so no file or folder name a scan found ends up
/// in the log. See [`redact_with`].
pub fn redact(s: &str) -> String {
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    static LOCAL: OnceLock<String> = OnceLock::new();
    redact_with(s, LOCAL.get_or_init(|| vt_core::win::known_folder(&FOLDERID_LocalAppData).unwrap_or_default()))
}

/// Replaces every path in `s` with `<path>`. A path is `X:\…`, `\\…` or a `\…` at the start
/// of a word, with `/` counting the same as `\`.
///
/// A path runs to the next thing a Windows name can't contain: `"`, `<`, `>`, `|`, `*`, `?`,
/// a tab or line break, or a `:` followed by a space. It also ends at a whole ` (error N)` or
/// ` (os error N)`, the way this app's messages put error codes after a path, as long as no
/// `\` or `/` comes after the code. Anything else,
/// spaces and commas included, could be part of a name, so a path that isn't followed by one
/// of those is redacted to the end of the message. A full stop right at the end is left out,
/// since no Windows name ends with one.
///
/// The one exception: a path to one of VibeTree's own job folders is kept from `\VibeTree\`
/// on, as `…\VibeTree\tmp\fast-C-<pid>-<n>-<n>`. It must sit in `local` (the user's real
/// `AppData\Local`) or in an app package's redirected copy of it (see [`package_cache`]), and
/// name a job the way the app does. Such a path ends at the first space, since none of its
/// parts contain one, and only counts if the app's own wording follows it (see
/// [`own_path_followed_ok`]). The text after it is redacted on its own.
pub fn redact_with(s: &str, local: &str) -> String {
    let b = s.as_bytes();
    let sep = |i: usize| matches!(b.get(i), Some(b'\\' | b'/'));
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let word_start = i == 0 || matches!(b[i - 1], b' ' | b'"' | b'\'' | b'(' | b')' | b'[' | b'=' | b'\t');
        let after_word = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let drive = !after_word && b[i].is_ascii_alphabetic() && b.get(i + 1) == Some(&b':') && sep(i + 2);
        // Anything that can start a name: server and folder names needn't start with an ASCII
        // letter (`\\_nas`, `\\Åsa-NAS`, `\Ärger`).
        let name_char = |c: &u8| !matches!(c, b'\\' | b'/' | b' ' | b'"' | b'<' | b'>' | b'|' | b'*' | b'\r' | b'\n' | b'\t');
        let unc = sep(i) && sep(i + 1) && b.get(i + 2).is_some_and(name_char);
        let rooted = word_start && b[i] == b'\\' && b.get(i + 1).is_some_and(name_char);
        if !(drive || unc || rooted) {
            let c = s[i..].chars().next().unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let end = path_end(s, i);
        match ours(&s[i..end], local) {
            Some((shown, used)) => {
                out.push_str(&shown);
                i += used;
            }
            None => {
                out.push_str("<path>");
                i = end;
            }
        }
    }
    out
}

fn path_end(s: &str, start: usize) -> usize {
    // `\\?\` and `\\.\` prefixes contain characters that otherwise end a path.
    let skip = if s[start..].starts_with("\\\\?\\") || s[start..].starts_with("\\\\.\\") { 4 } else { 0 };
    let rest = &s[start + skip..];
    let mut end = rest.len();
    if let Some(k) = rest.find(['"', '<', '>', '|', '*', '?', '\r', '\n', '\t']) {
        end = end.min(k);
    }
    if let Some(k) = rest.find(": ") {
        end = end.min(k);
    }
    // An error code ends the path only at the end of the message or before `: `, the only
    // places this app and Rust's I/O errors put one. A name like `Q3 (error 5), salaries.xlsx`
    // or `Clients (error 5) Acme` would otherwise end the path early and show the rest.
    if let Some(k) = rest.match_indices(" (").map(|(k, _)| k).find(|&k| error_code_ends(&rest[k..])) {
        end = end.min(k);
    }
    let mut e = start + skip + end;
    if e == s.len() {
        while e > start && s.as_bytes()[e - 1] == b'.' {
            e -= 1;
        }
    }
    e
}

/// Whether `s` starts with ` (error N)` or ` (os error N)`, the way this app's messages and
/// Rust's I/O errors put an error code after a path, followed by the end or a space.
fn error_code_at(s: &str) -> bool {
    let Some(rest) = s.strip_prefix(" (os error ").or_else(|| s.strip_prefix(" (error ")) else { return false };
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    n > 0 && rest[n..].starts_with(')') && matches!(rest.as_bytes().get(n + 1), None | Some(b' ' | b'.' | b','))
}

/// Whether `s` is ` (error N)` or ` (os error N)` followed by the end of the message (or a
/// final full stop) or by `: `.
fn error_code_ends(s: &str) -> bool {
    let Some(rest) = s.strip_prefix(" (os error ").or_else(|| s.strip_prefix(" (error ")) else { return false };
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    n > 0 && rest[n..].strip_prefix(')').is_some_and(|after| after.is_empty() || after == "." || after.starts_with(": "))
}

/// What may follow one of our own job paths in a message: the end, `: `, an error code, or
/// the way `helper.rs` words a refusal.
fn own_path_followed_ok(after: &str) -> bool {
    after.is_empty()
        || after.starts_with(": ")
        || error_code_at(after)
        || [" is a junction or link", " isn't a folder", " isn't a plain path", " has no parent folder", " doesn't match its hash", " became a junction or link"]
            .iter()
            .any(|w| after.starts_with(w))
}

/// If `p` (a path, maybe followed by more text) starts with a path to one of VibeTree's own
/// job folders or files, its shortened form and how many bytes of `p` that path takes.
fn ours(p: &str, local: &str) -> Option<(String, usize)> {
    let lower = p.to_ascii_lowercase();
    let k = lower.find("\\vibetree\\tmp")?;
    let prefix = &p[..k];
    let package = package_cache(prefix, local);
    if !(local.len() > 3 && prefix.eq_ignore_ascii_case(local)) && package.is_none() {
        return None;
    }
    // The path ends at the first space (none of our own names contain one), and only if what
    // comes next is how the app's own messages go on. Otherwise this isn't ours.
    // `p` runs to where `path_end` stopped, so any separator left after `used` means the
    // path goes on past the space.
    let used = p[k..].find(' ').map_or(p.len(), |n| k + n);
    if p[used..].contains(['\\', '/']) || !own_path_followed_ok(&p[used..]) {
        return None;
    }
    let mut parts = p[k + "\\vibetree\\tmp".len()..used].split('\\');
    if parts.next() != Some("") {
        return None;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (None, _, _) => {}
        (Some(job), file, None) if job_name(job) && file.is_none_or(|f| ["status.json", "progress", "error", "scan.vts", "rename-error"].contains(&f)) => {}
        _ => return None,
    }
    let shown = match package {
        Some(name) => format!("…\\Packages\\{name}\\…{}", &p[k..used]),
        None => format!("…{}", &p[k..used]),
    };
    Some((shown, used))
}

/// For a packaged process's redirected AppData, `<root>\<name>\LocalCache\Local`: the package
/// name. `<root>` must be one of the two places Windows keeps package data: `local\Packages`,
/// or `<drive>:\WpSystem\<user SID>\AppData\Local\Packages` when apps were moved to another
/// drive.
fn package_cache<'a>(prefix: &'a str, local: &str) -> Option<&'a str> {
    let lower = prefix.to_ascii_lowercase();
    let head = lower.strip_suffix("\\localcache\\local")?;
    let q = head.rfind('\\')?;
    let (root, name) = (&lower[..q], &prefix[q + 1..head.len()]);
    let plain = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let local_root = local.len() > 3 && root.eq_ignore_ascii_case(&format!("{local}\\Packages"));
    let moved_root = root.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && root.get(1..).and_then(|r| r.strip_prefix(":\\wpsystem\\s-1-")).and_then(|r| r.strip_suffix("\\appdata\\local\\packages")).is_some_and(|sid| {
            !sid.is_empty() && sid.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        });
    (plain && (local_root || moved_root)).then_some(name)
}

/// A job folder name as `elevate::Job::new` makes it: `<kind>[-<letter>]-<pid>-<nanos>-<n>`,
/// maybe with `.json` or `.cancel` after it.
fn job_name(n: &str) -> bool {
    let n = n.strip_suffix(".json").or_else(|| n.strip_suffix(".cancel")).unwrap_or(n);
    let parts: Vec<&str> = n.split('-').collect();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (4..=5).contains(&parts.len())
        && parts[0].bytes().all(|b| b.is_ascii_lowercase())
        && !parts[0].is_empty()
        && (parts.len() == 4 || (parts[1].len() == 1 && parts[1].bytes().all(|b| b.is_ascii_alphabetic())))
        && parts[parts.len() - 3..].iter().all(|p| digits(p))
}

#[cfg(test)]
mod tests {
    use super::{append, redact_with, MAX_BYTES};

    const LOCAL: &str = r"C:\Users\John Smith\AppData\Local";

    fn r(s: &str) -> String {
        redact_with(s, LOCAL)
    }

    #[test]
    fn a_full_log_moves_aside() {
        let d = std::env::temp_dir().join(format!("vt-log-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("vibetree.log");
        std::fs::write(&p, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        std::fs::write(d.join("vibetree.1.log"), b"older").unwrap();
        append(&p, "new line\r\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new line\r\n");
        assert_eq!(std::fs::metadata(d.join("vibetree.1.log")).unwrap().len(), MAX_BYTES + 1, "replaced the older one");
        append(&p, "second\r\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new line\r\nsecond\r\n", "appends below the limit");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn paths_are_redacted() {
        assert_eq!(r(r"can't open C:\Users\me\secret plan.docx (error 5)"), "can't open <path> (error 5)");
        assert_eq!(r(r"can't open C:\No Such Folder\x: The system cannot find the path (os error 3)"), "can't open <path>: The system cannot find the path (os error 3)");
        assert_eq!(r(r"C:\Projects\a is a junction or link"), "<path>");
        assert_eq!(r(r"failed: D:\x\y.txt: access denied"), "failed: <path>: access denied");
        assert_eq!(r(r"opened \\?\C:\Windows\Temp"), "opened <path>");
        assert_eq!(r(r#"path "C:\a b\c.txt" missing"#), "path \"<path>\" missing");
        assert_eq!(r(r"Empties C:\Windows\Temp."), "Empties <path>.");
        assert_eq!(r("no paths here: 3 items, 1.2 GB"), "no paths here: 3 items, 1.2 GB");
        assert_eq!(r("ratio 3:\\ odd"), "ratio 3:\\ odd", "a digit isn't a drive");
    }

    #[test]
    fn names_with_punctuation_stay_hidden() {
        assert_eq!(r(r"C:\Taxes, 2026; final\return.pdf is gone"), "<path>", "commas and semicolons are legal in names");
        assert_eq!(r(r"C:\a (copy)\b.txt missing"), "<path>", "so are brackets");
        assert_eq!(r(r"C:\Bob's files\x.txt"), "<path>", "and apostrophes");
        assert_eq!(r(r"\\server\share\f.txt, then more"), "<path>");
    }

    #[test]
    fn other_path_forms_are_redacted() {
        assert_eq!(r("can't open C:/Users/me/secret.txt (error 2)"), "can't open <path> (error 2)");
        assert_eq!(r("//server/share/x"), "<path>");
        assert_eq!(r(r"moved to \Users\me\secret.txt"), "moved to <path>");
        assert_eq!(r("and/or 1/2 km/h"), "and/or 1/2 km/h", "slashes in words aren't paths");
    }

    #[test]
    fn own_folders_are_shortened() {
        assert_eq!(
            r(r"can't create C:\Users\John Smith\AppData\Local\VibeTree\tmp\fast-C-1-2-0: exists (os error 183)"),
            r"can't create …\VibeTree\tmp\fast-C-1-2-0: exists (os error 183)"
        );
        assert_eq!(
            r(r"D:\WpSystem\S-1-5-21-7-8-9-1001\AppData\Local\Packages\Claude_abc\LocalCache\Local\VibeTree\tmp\fast-C-9-8-0 is a junction or link"),
            r"…\Packages\Claude_abc\…\VibeTree\tmp\fast-C-9-8-0 is a junction or link"
        );
        assert_eq!(
            r(r"C:\Users\John Smith\AppData\Local\Packages\Claude_abc\LocalCache\Local\VibeTree\tmp\fast-C-9-8-0 (os error 5)"),
            r"…\Packages\Claude_abc\…\VibeTree\tmp\fast-C-9-8-0 (os error 5)"
        );
        assert_eq!(r(r"can't read C:\Users\John Smith\AppData\Local\VibeTree\tmp\clean-9-8-0.json: gone"), r"can't read …\VibeTree\tmp\clean-9-8-0.json: gone");
        assert_eq!(r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp\uninstall-9-8-0\status.json"), r"…\VibeTree\tmp\uninstall-9-8-0\status.json");
        assert_eq!(r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp is a junction or link"), r"…\VibeTree\tmp is a junction or link");
    }

    #[test]
    fn lookalikes_of_own_folders_stay_hidden() {
        assert_eq!(r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp\my notes.txt"), "<path>", "not a job name");
        assert_eq!(r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp\fast-C-1-2-0\secret.docx"), "<path>", "not a helper file");
        assert_eq!(r(r"E:\Backup\VibeTree\tmp\fast-C-1-2-0 secret.txt"), "<path>", "not in AppData");
        assert_eq!(r(r"C:\x\Packages\a b\LocalCache\Local\VibeTree\tmp\fast-C-1-2-0"), "<path>", "not the package layout");
        assert_eq!(r(r"C:\Users\me\Projects\VibeTree\src\main.rs"), "<path>", "not our tmp folder");
        assert_eq!(r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp\fast-C-1-2-0 secret plan\x.docx"), "<path>", "not followed by our wording");
        assert_eq!(
            r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp\fast-C-1-2-0 is a junction or link\secret\x.docx"),
            "<path>",
            "our wording, but the path goes on"
        );
        assert_eq!(r(r"C:\Users\John Smith\AppData\Local\VibeTree\tmp\fast-C-1-2-0 (os error 5) x\secret.docx"), "<path>", "a code, but the path goes on");
        assert_eq!(r(r"E:\Docs\x\AppData\Local\Packages\p\LocalCache\Local\VibeTree\tmp\fast-C-1-2-0"), "<path>", "not a package root");
        assert_eq!(r(r"D:\WpSystem\Bob\AppData\Local\Packages\p\LocalCache\Local\VibeTree\tmp\fast-C-1-2-0"), "<path>", "not a SID");
    }

    #[test]
    fn error_codes_end_a_path_only_when_whole() {
        assert_eq!(r(r"can't open C:\x (error 5) secret\plan.docx"), "can't open <path>", "a separator after the code");
        assert_eq!(r(r"can't open C:\x (error) plan.docx"), "can't open <path>", "no number");
        assert_eq!(r(r"can't open C:\x (error 5x) plan"), "can't open <path>", "not just digits");
        assert_eq!(r(r"can't open C:\x\y (os error 2)"), "can't open <path> (os error 2)");
        assert_eq!(r(r"can't open C:\x\y (os error 2): gone"), "can't open <path> (os error 2): gone");
        assert_eq!(r(r"can't open D:\Clients (error 5) Acme Corp: Access is denied"), "can't open <path>: Access is denied", "more name after the code");
        assert_eq!(r(r"C:\a\Salary (error 5).docx"), "<path>");
        assert_eq!(r(r"C:\a\Q3 (error 5), salaries.xlsx"), "<path>");
    }

    #[test]
    fn network_and_rooted_paths_with_any_first_letter() {
        assert_eq!(r(r"can't open \\_srv\share\secret.docx (error 53)"), "can't open <path> (error 53)");
        assert_eq!(r(r"can't open \\-nas\share\secret.docx"), "can't open <path>");
        assert_eq!(r(r"can't open \\Åsa-NAS\Dokument\Kunder: gone"), "can't open <path>: gone");
        assert_eq!(r(r"moved to \Ärger\secret.txt"), "moved to <path>");
    }

    #[test]
    fn rooted_paths_after_brackets_and_quotes() {
        assert_eq!(r(r"(see)\Users\me\secret.txt"), "(see)<path>");
        assert_eq!(r(r"'\Users\me\secret.txt'"), "'<path>");
    }
}
