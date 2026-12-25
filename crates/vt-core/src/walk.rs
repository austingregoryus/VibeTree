//! Folder-by-folder scanner. Works on any file system, any share, without admin.
//!
//! Each directory is listed with one handle and `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)`,
//! which returns logical and allocated size per entry in a single call. Shares that do not support
//! that class fall back to `FindFirstFileExW`, which has no allocation size.
//! Subdirectories are scanned in parallel on rayon's work-stealing pool.

use std::sync::atomic::Ordering::Relaxed;

use rayon::prelude::*;
use windows_sys::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_NO_MORE_FILES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileIdExtdDirectoryInfo, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
    FindNextFileW, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FIND_FIRST_EX_LARGE_FETCH,
    OPEN_EXISTING, WIN32_FIND_DATAW,
};

use crate::model::*;
use crate::win::{disk_space, final_path, last_error, long_path, now_unix, plain_path, Handle};
use crate::Progress;

const A_HIDDEN: u32 = 0x2;
const A_SYSTEM: u32 = 0x4;
const A_DIR: u32 = 0x10;
const A_SPARSE: u32 = 0x200;
const A_REPARSE: u32 = 0x400;
const A_COMPRESSED: u32 = 0x800;
const A_OFFLINE: u32 = 0x1000;
const A_RECALL_ON_OPEN: u32 = 0x40000;
const A_RECALL_ON_DATA: u32 = 0x400000;

/// WOF / CompactOS file compression reparse tag (`IO_REPARSE_TAG_WOF`).
pub const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;

/// Name-surrogate reparse points (junctions, symlinks, mount points) point somewhere else.
/// Other reparse points (OneDrive placeholders, dedup, WOF) are ordinary files and folders.
pub fn is_link_tag(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// `F_REPARSE` is only set for links; see [`is_link_tag`].
fn entry_flags(attrs: u32, tag: u32) -> u16 {
    let mut f = attr_flags(attrs);
    if f & F_REPARSE != 0 && !is_link_tag(tag) {
        f &= !F_REPARSE;
    }
    if attrs & A_REPARSE != 0 && tag == IO_REPARSE_TAG_WOF {
        f |= F_WOF;
    }
    f
}

pub fn attr_flags(a: u32) -> u16 {
    let mut f = 0;
    if a & A_DIR != 0 {
        f |= F_DIR;
    }
    if a & A_REPARSE != 0 {
        f |= F_REPARSE;
    }
    if a & A_HIDDEN != 0 {
        f |= F_HIDDEN;
    }
    if a & A_SYSTEM != 0 {
        f |= F_SYSTEM;
    }
    if a & (A_OFFLINE | A_RECALL_ON_OPEN | A_RECALL_ON_DATA) != 0 {
        f |= F_CLOUD;
    }
    if a & A_COMPRESSED != 0 {
        f |= F_COMPRESSED;
    }
    if a & A_SPARSE != 0 {
        f |= F_SPARSE;
    }
    f
}

struct Entry {
    name_off: u32,
    name_len: u32,
    flags: u16,
    size: u64,
    alloc: u64,
    mtime: i64,
    /// The latest of its creation, write and change times. Unpacking and copying keep a file's
    /// old write time, so only this says how long it has been here.
    newest: i64,
}

#[derive(Default)]
struct Chunk {
    names: Vec<u16>,
    entries: Vec<Entry>,
    /// (index into `entries`, that subdirectory's contents)
    subs: Vec<(u32, Chunk)>,
}

/// Scans `root` (a drive like `C:\`, a folder, or a UNC share).
pub fn scan(root: &str, progress: &Progress) -> anyhow::Result<Tree> {
    let started = now_unix();
    let t0 = std::time::Instant::now();
    let display = normalize_root(root);
    let lp = long_path(&display);
    let meta_attr = std::fs::metadata(&display).map_err(|e| anyhow::anyhow!("can't open {display}: {e}"))?;
    anyhow::ensure!(meta_attr.is_dir(), "{display} is not a folder");

    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let net = display.starts_with("\\\\");
    // Directory listing is I/O bound: oversubscribe local disks, cap concurrency on shares.
    let n = if net { 8 } else { (threads * 2).clamp(4, 32) };
    // Deep trees recurse once per level; the long-path limit allows about 16,000 levels.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(n).stack_size(64 << 20).build()?;
    let (chunk, denied) = pool.install(|| scan_dir(lp, progress));

    if progress.cancel.load(Relaxed) {
        anyhow::bail!("scan cancelled");
    }
    let mut raw = RawTree::default();
    let root_name: Vec<u16> = display.encode_utf16().collect();
    raw.push(NONE, &root_name, F_DIR | if denied { F_DENIED } else { 0 }, 0, 0, 0);
    append(&mut raw, 0, chunk);
    let (total, free) = disk_space(&display).unwrap_or((0, 0));
    let meta = ScanMeta {
        root_path: display,
        mode: "walk".into(),
        started,
        duration_ms: t0.elapsed().as_millis() as u64,
        denied: progress.denied.load(Relaxed),
        volume_total: total,
        volume_free: free,
    };
    Ok(Tree::from_raw(raw, meta))
}

/// `c:` → `C:\`, trailing slashes trimmed except on a drive root (including `\\?\C:\`).
pub fn normalize_root(root: &str) -> String {
    let mut s = root.trim().replace('/', "\\");
    let min_len = if s.starts_with("\\\\?\\") && s.len() >= 6 && s.as_bytes()[5] == b':' { 7 } else { 3 };
    while s.len() > min_len && s.ends_with('\\') {
        s.pop();
    }
    if s.len() == 2 && s.ends_with(':') {
        s.push('\\');
    }
    if s.len() >= 2 && s.as_bytes()[1] == b':' {
        s[..1].make_ascii_uppercase();
    }
    s
}

/// Without recursion, so very deep trees can't overflow the caller's stack.
fn append(raw: &mut RawTree, parent: u32, chunk: Chunk) {
    let mut stack = vec![(parent, chunk)];
    while let Some((parent, chunk)) = stack.pop() {
        let base = raw.nodes.len() as u32;
        for e in &chunk.entries {
            raw.push(parent, &chunk.names[e.name_off as usize..(e.name_off + e.name_len) as usize], e.flags, e.size, e.alloc, e.mtime);
        }
        // Reversed so the first subfolder comes off the stack first.
        stack.extend(chunk.subs.into_iter().rev().map(|(idx, sub)| (base + idx, sub)));
    }
}

fn join(dir: &[u16], name: &[u16]) -> Vec<u16> {
    let mut p = Vec::with_capacity(dir.len() + 1 + name.len());
    p.extend_from_slice(dir);
    if p.last() != Some(&(b'\\' as u16)) {
        p.push(b'\\' as u16);
    }
    p.extend_from_slice(name);
    p
}

/// Returns the directory's contents and whether it could not be read.
fn scan_dir(path: Vec<u16>, progress: &Progress) -> (Chunk, bool) {
    if progress.cancel.load(Relaxed) {
        return (Chunk::default(), false);
    }
    let mut chunk = Chunk::default();
    let listed = list_dir(&path, &mut chunk);
    if listed != Listed::Full {
        progress.denied.fetch_add(1, Relaxed);
        if listed == Listed::Failed {
            return (chunk, true);
        }
    }
    let dirs = progress.dirs.fetch_add(1, Relaxed);
    if dirs.is_multiple_of(256) {
        if let Ok(mut cur) = progress.current.try_lock() {
            *cur = display_path(&path);
        }
    }
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut subdirs: Vec<(u32, Vec<u16>)> = Vec::new();
    for (i, e) in chunk.entries.iter().enumerate() {
        if e.flags & F_DIR != 0 {
            if e.flags & F_REPARSE == 0 {
                let name = &chunk.names[e.name_off as usize..(e.name_off + e.name_len) as usize];
                subdirs.push((i as u32, join(&path, name)));
            }
        } else {
            files += 1;
            bytes += e.alloc;
        }
    }
    progress.files.fetch_add(files, Relaxed);
    progress.bytes.fetch_add(bytes, Relaxed);

    let results: Vec<(u32, (Chunk, bool))> = subdirs.into_par_iter().map(|(i, p)| (i, scan_dir(p, progress))).collect();
    for (i, (sub, denied)) in results {
        if denied {
            chunk.entries[i as usize].flags |= F_DENIED;
        }
        chunk.subs.push((i, sub));
    }
    // A listing cut short counts as unreadable, so the folder is flagged rather than silently small.
    (chunk, listed == Listed::Partial)
}

fn display_path(p: &[u16]) -> String {
    let s = String::from_utf16_lossy(p);
    if let Some(r) = s.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{r}")
    } else {
        s.strip_prefix("\\\\?\\").map(str::to_owned).unwrap_or(s)
    }
}

fn is_dot(name: &[u16]) -> bool {
    name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Listed {
    Full,
    /// Read failed after some entries came back (a share dropped, say).
    Partial,
    Failed,
}

/// Lists one directory into `chunk`.
fn list_dir(path: &[u16], chunk: &mut Chunk) -> Listed {
    let mut z = path.to_vec();
    z.push(0);
    let h = unsafe {
        CreateFileW(
            z.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    let Some(h) = Handle::valid(h) else { return Listed::Failed };
    list_handle(&h, Some(path), chunk)
}

/// Lists one directory into `chunk`, refusing junctions/symlinks at `path` itself.
fn list_dir_no_link(path: &[u16], chunk: &mut Chunk) -> Listed {
    let mut z = path.to_vec();
    z.push(0);
    let h = unsafe {
        CreateFileW(
            z.as_ptr(),
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    let Some(h) = Handle::valid(h) else { return Listed::Failed };
    if link_state(&h) != Some((true, false)) {
        return Listed::Failed;
    }
    list_handle(&h, Some(path), chunk)
}

/// Lists the directory open as `h`. `path` is only used by the fallback for shares, which
/// lists by name; without it a folder that needs the fallback fails to list.
fn list_handle(h: &Handle, path: Option<&[u16]>, chunk: &mut Chunk) -> Listed {
    thread_local! {
        // 64 KiB, 8-byte aligned, reused per worker thread (never held across recursion).
        static DIR_BUF: std::cell::RefCell<Vec<u64>> = std::cell::RefCell::new(vec![0u64; 8192]);
    }
    DIR_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let mut first = true;
        let mut name_scratch: Vec<u16> = Vec::new();
        loop {
            let ok = unsafe { GetFileInformationByHandleEx(h.0, FileIdExtdDirectoryInfo, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32) };
            if ok == 0 {
                let err = last_error();
                if err == ERROR_NO_MORE_FILES {
                    return Listed::Full;
                }
                if first && matches!(err, ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION) {
                    return path.map_or(Listed::Failed, |path| list_dir_find(path, chunk));
                }
                return if first { Listed::Failed } else { Listed::Partial };
            }
            first = false;
            let bytes: &[u8] = bytemuck::cast_slice(&buf);
            let mut off = 0usize;
            while let Some(rec) = bytes.get(off..) {
                if rec.len() < 88 {
                    break;
                }
                let next = u32::from_le_bytes(rec[0..4].try_into().unwrap()) as usize;
                let time = |at: usize| i64::from_le_bytes(rec[at..at + 8].try_into().unwrap());
                // CreationTime, LastAccessTime (not used), LastWriteTime, ChangeTime.
                let mtime = time(24);
                let newest = time(8).max(mtime).max(time(32));
                let size = i64::from_le_bytes(rec[40..48].try_into().unwrap()).max(0) as u64;
                let alloc = i64::from_le_bytes(rec[48..56].try_into().unwrap()).max(0) as u64;
                let attrs = u32::from_le_bytes(rec[56..60].try_into().unwrap());
                let name_bytes = u32::from_le_bytes(rec[60..64].try_into().unwrap()) as usize;
                let tag = u32::from_le_bytes(rec[68..72].try_into().unwrap());
                if name_bytes.is_multiple_of(2) {
                    if let Some(raw_name) = rec.get(88..88 + name_bytes) {
                        let name: &[u16] = match bytemuck::try_cast_slice::<u8, u16>(raw_name) {
                            Ok(s) => s,
                            Err(_) => {
                                name_scratch.clear();
                                name_scratch.extend(raw_name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])));
                                &name_scratch
                            }
                        };
                        if !is_dot(name) {
                            let flags = entry_flags(attrs, tag);
                            let (size, alloc) = if flags & F_DIR != 0 { (0, 0) } else { (size, alloc) };
                            push(chunk, name, flags, size, alloc, filetime_to_unix(mtime), filetime_to_unix(newest));
                        }
                    }
                }
                if next == 0 {
                    break;
                }
                off = match off.checked_add(next) {
                    Some(o) if o < bytes.len() => o,
                    _ => break,
                };
            }
        }
    })
}

/// Allocated bytes and file count under `path`. With `cutoff > 0`, only files that were
/// neither added nor changed since that Unix time count. Never follows junctions or symlinks.
pub fn measure(path: &str, cutoff: i64) -> (u64, u64) {
    fn rec(p: Vec<u16>, cutoff: i64, depth: u32) -> (u64, u64) {
        let mut c = Chunk::default();
        if depth > MAX_DEPTH || list_dir_no_link(&p, &mut c) == Listed::Failed {
            return (0, 0);
        }
        let mut subs = Vec::new();
        let (mut b, mut n) = (0u64, 0u64);
        for e in &c.entries {
            if e.flags & F_DIR != 0 {
                if e.flags & F_REPARSE == 0 {
                    subs.push(join(&p, &c.names[e.name_off as usize..(e.name_off + e.name_len) as usize]));
                }
            } else if cutoff <= 0 || e.newest < cutoff {
                b += e.alloc;
                n += 1;
            }
        }
        let (sb, sn) = if subs.len() <= 1 {
            subs.into_iter().map(|s| rec(s, cutoff, depth + 1)).fold((0, 0), |x, y| (x.0 + y.0, x.1 + y.1))
        } else {
            subs.into_par_iter().map(|s| rec(s, cutoff, depth + 1)).reduce(|| (0, 0), |x, y| (x.0 + y.0, x.1 + y.1))
        };
        (b + sb, n + sn)
    }
    rec(long_path(path), cutoff, 0)
}

/// How deep `measure` and the delete functions go. They run on ordinary thread stacks.
const MAX_DEPTH: u32 = 1000;

#[derive(Default, Debug, Clone, Copy, serde::Serialize)]
pub struct DeleteReport {
    pub freed: u64,
    pub deleted: u64,
    /// Files that could not be removed (usually in use). They are left alone.
    pub skipped: u64,
}

/// Deletes what is inside `path` (not `path` itself). With `cutoff > 0`, only files
/// and folders neither added nor changed since then. Files in use are skipped, not forced.
///
/// Links are never followed:
/// - `path` itself must not be a junction or symlink.
/// - Junctions and symlinks inside are unlinked, not entered.
/// - Every folder is opened without following a link at its name and held open without
///   delete sharing while its contents go, so nobody can rename it.
/// - Everything below `path` is opened and deleted through its parent's handle, never by
///   path, so a folder emptied and turned into a junction meanwhile redirects nothing.
///
/// With `strict` (the elevated helper), `path` must also resolve to itself with no
/// junction anywhere along it, the share fallback (which lists by path) is never used, and
/// read-only files are left alone. Otherwise they are deleted without clearing the
/// attribute (a hard link shares that attribute with the file it points at).
pub fn delete_contents(path: &str, cutoff: i64, strict: bool) -> anyhow::Result<DeleteReport> {
    let root = long_path(path);
    let (h, link) = open_pinned(&root).ok_or_else(|| anyhow::anyhow!("can't open {path} (error {})", last_error()))?;
    anyhow::ensure!(!link, "{path} is a link or junction; VibeTree doesn't follow links");
    if strict {
        let want = plain_path(&String::from_utf16_lossy(&root));
        let real = final_path(&h).unwrap_or_default();
        anyhow::ensure!(real.eq_ignore_ascii_case(&want), "{path} resolves to {real}; refusing to empty it");
    }
    let mut r = DeleteReport::default();
    rec(&h, &root, cutoff, strict, 0, &mut r);
    Ok(r)
}

/// Deletes `path` and everything in it, with the same rules as [`delete_contents`].
pub fn delete_tree(path: &str) -> anyhow::Result<DeleteReport> {
    let r = delete_contents(path, 0, false)?;
    // By name: if it were swapped for a junction now, this removes the junction, not its target.
    let _ = std::fs::remove_dir(std::ffi::OsString::from_wide_path(&long_path(path)));
    Ok(r)
}

/// Opens a folder without following a link at its last component, shared for read and
/// write but not delete, so it can't be renamed or replaced while open.
/// Returns the handle and whether it is a link.
pub fn open_pinned(path: &[u16]) -> Option<(Handle, bool)> {
    let mut z = path.to_vec();
    z.push(0);
    let h = unsafe {
        CreateFileW(
            z.as_ptr(),
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    let h = Handle::valid(h)?;
    match link_state(&h)? {
        (true, link) => Some((h, link)),
        (false, _) => None,
    }
}

/// For an open handle: whether it is a folder, and whether it is a junction or symlink.
pub fn link_state(h: &Handle) -> Option<(bool, bool)> {
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandleEx(h.0, FileAttributeTagInfo, (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(), std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32) };
    if ok == 0 {
        return None;
    }
    Some((info.FileAttributes & A_DIR != 0, info.FileAttributes & A_REPARSE != 0 && is_link_tag(info.ReparseTag)))
}

fn rec(h: &Handle, p: &[u16], cutoff: i64, strict: bool, depth: u32, r: &mut DeleteReport) {
    let mut c = Chunk::default();
    // Strict never lists by name: the fallback would read whatever the path leads to now.
    if depth > MAX_DEPTH || list_handle(h, (!strict).then_some(p), &mut c) == Listed::Failed {
        r.skipped += 1;
        return;
    }
    for e in &c.entries {
        let name = &c.names[e.name_off as usize..(e.name_off + e.name_len) as usize];
        if e.flags & F_DIR != 0 {
            let Some(ch) = open_at(h, name, true) else {
                r.skipped += 1;
                continue;
            };
            match link_state(&ch) {
                Some((true, false)) => {
                    rec(&ch, &join(p, name), cutoff, strict, depth + 1, r);
                    // Only succeeds once empty, which is exactly what we want. A folder made or
                    // filled recently stays: a program may be about to use it.
                    if cutoff <= 0 || e.newest < cutoff {
                        mark_deleted(&ch, strict);
                    }
                }
                // A link: the handle is the link itself, so this removes only the link.
                Some((true, true)) => {
                    if mark_deleted(&ch, strict) {
                        r.deleted += 1;
                    } else {
                        r.skipped += 1;
                    }
                }
                _ => r.skipped += 1,
            }
        } else if cutoff <= 0 || e.newest < cutoff {
            // The age is checked again on the file actually opened, in case it was replaced.
            // A file with other hard-link names keeps its data, so it frees nothing.
            let done = open_at(h, name, false).and_then(|f| {
                let (newest, links) = basic_of(&f)?;
                ((cutoff <= 0 || newest < cutoff) && mark_deleted(&f, strict)).then_some(links)
            });
            match done {
                Some(links) => {
                    if links <= 1 {
                        r.freed += e.alloc;
                    }
                    r.deleted += 1;
                }
                None => r.skipped += 1,
            }
        }
    }
}

/// Opens `name` inside the folder open as `parent`, never following a link at `name`.
/// The open is relative to the handle, so it doesn't go through any path above it again:
/// a folder higher up swapped for a junction after the listing can't redirect it.
/// Folders are opened without delete sharing, so they can't be renamed while held.
fn open_at(parent: &Handle, name: &[u16], dir: bool) -> Option<Handle> {
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{NtCreateFile, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT};
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, SYNCHRONIZE};
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    if name.is_empty() || name.len() > 32767 || name.contains(&(b'\\' as u16)) || is_dot(name) {
        return None;
    }
    let mut wname = name.to_vec();
    let bytes = (wname.len() * 2) as u16;
    let us = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: wname.as_mut_ptr() };
    // Case-sensitive on purpose: the name is exactly what the listing returned.
    let oa = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.0,
        ObjectName: &us,
        Attributes: 0,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let open = |access: u32| {
        let (share, kind) = if dir { (FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_DIRECTORY_FILE) } else { (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, FILE_NON_DIRECTORY_FILE) };
        let mut h = std::ptr::null_mut();
        let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let st = unsafe { NtCreateFile(&mut h, access | SYNCHRONIZE, &oa, &mut iosb, std::ptr::null(), 0, share, FILE_OPEN, kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT, std::ptr::null(), 0) };
        (st >= 0).then(|| Handle(h))
    };
    if dir {
        // Without delete rights the folder can still be emptied; it just stays.
        open(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | DELETE).or_else(|| open(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES))
    } else {
        open(FILE_READ_ATTRIBUTES | DELETE)
    }
}

/// The latest of an open file's creation, write and change times, as Unix seconds, and how many hard-link names it has.
fn basic_of(h: &Handle) -> Option<(i64, u32)> {
    use windows_sys::Win32::Storage::FileSystem::{FileBasicInfo, FileStandardInfo, FILE_BASIC_INFO, FILE_STANDARD_INFO};
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let mut std_info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(h.0, FileBasicInfo, (&mut info as *mut FILE_BASIC_INFO).cast(), std::mem::size_of::<FILE_BASIC_INFO>() as u32) != 0
            && GetFileInformationByHandleEx(h.0, FileStandardInfo, (&mut std_info as *mut FILE_STANDARD_INFO).cast(), std::mem::size_of::<FILE_STANDARD_INFO>() as u32) != 0
    };
    ok.then(|| (filetime_to_unix(info.CreationTime.max(info.LastWriteTime).max(info.ChangeTime)), std_info.NumberOfLinks))
}

/// Marks an open file or folder for deletion when its handle closes. A folder that isn't
/// empty refuses. Outside `strict`, a read-only file goes too, without its attribute being
/// changed (a hard link shares that attribute with the file it points at).
fn mark_deleted(h: &Handle, strict: bool) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, FileDispositionInfoEx, SetFileInformationByHandle, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    };
    let flags = if strict { FILE_DISPOSITION_FLAG_DELETE } else { FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE };
    let ex = FILE_DISPOSITION_INFO_EX { Flags: flags };
    if unsafe { SetFileInformationByHandle(h.0, FileDispositionInfoEx, (&ex as *const FILE_DISPOSITION_INFO_EX).cast(), std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32) } != 0 {
        return true;
    }
    // File systems without the extended class (FAT, older shares).
    if !matches!(last_error(), ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION) {
        return false;
    }
    let old = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe { SetFileInformationByHandle(h.0, FileDispositionInfo, (&old as *const FILE_DISPOSITION_INFO).cast(), std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32) != 0 }
}

trait FromWidePath {
    fn from_wide_path(w: &[u16]) -> std::ffi::OsString;
}
impl FromWidePath for std::ffi::OsString {
    fn from_wide_path(w: &[u16]) -> std::ffi::OsString {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(w)
    }
}

fn push(chunk: &mut Chunk, name: &[u16], flags: u16, size: u64, alloc: u64, mtime: i64, newest: i64) {
    let name_off = chunk.names.len() as u32;
    chunk.names.extend_from_slice(name);
    chunk.entries.push(Entry { name_off, name_len: name.len() as u32, flags, size, alloc, mtime, newest });
}

/// Fallback for shares without `FileIdExtdDirectoryInfo`. No allocation size: logical size is used.
fn list_dir_find(path: &[u16], chunk: &mut Chunk) -> Listed {
    let mut pat = join(path, &[b'*' as u16]);
    pat.push(0);
    let mut fd: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let h = unsafe { FindFirstFileExW(pat.as_ptr(), FindExInfoBasic, (&mut fd as *mut WIN32_FIND_DATAW).cast(), FindExSearchNameMatch, std::ptr::null(), FIND_FIRST_EX_LARGE_FETCH) };
    if h.is_null() || h == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Listed::Failed;
    }
    loop {
        let len = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
        let name = &fd.cFileName[..len];
        if !is_dot(name) {
            // For reparse points, dwReserved0 holds the tag.
            let flags = entry_flags(fd.dwFileAttributes, fd.dwReserved0);
            let size = if flags & F_DIR != 0 { 0 } else { ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64 };
            let time = |t: windows_sys::Win32::Foundation::FILETIME| ((t.dwHighDateTime as i64) << 32) | t.dwLowDateTime as i64;
            let ft = time(fd.ftLastWriteTime);
            let alloc = if flags & F_CLOUD != 0 { 0 } else { size };
            push(chunk, name, flags, size, alloc, filetime_to_unix(ft), filetime_to_unix(ft.max(time(fd.ftCreationTime))));
        }
        if unsafe { FindNextFileW(h, &mut fd) } == 0 {
            break;
        }
    }
    // Anything but "no more files" (a share dropping, say) means the list is incomplete.
    let done = last_error() == ERROR_NO_MORE_FILES;
    unsafe { FindClose(h) };
    if done {
        Listed::Full
    } else {
        Listed::Partial
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_roots() {
        assert_eq!(normalize_root("c:"), "C:\\");
        assert_eq!(normalize_root("c:\\"), "C:\\");
        assert_eq!(normalize_root("d:/Projects/"), "D:\\Projects");
        assert_eq!(normalize_root("\\\\nas\\media\\"), "\\\\nas\\media");
    }

    #[test]
    fn scans_a_temp_tree() {
        let dir = std::env::temp_dir().join(format!("vt-walk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/big.bin"), vec![1u8; 100_000]).unwrap();
        std::fs::write(dir.join("a/small.txt"), b"hi").unwrap();
        std::fs::write(dir.join("top.txt"), vec![0u8; 5000]).unwrap();
        let p = Progress::default();
        let t = scan(dir.to_str().unwrap(), &p).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(t.files(0), 3);
        assert_eq!(t.size(0), 105_002);
        assert!(t.alloc(0) >= 100_000);
        let kids: Vec<String> = t.children(0).map(|c| t.name(c)).collect();
        assert_eq!(kids, ["a", "top.txt"]);
        assert_eq!(p.files.load(Relaxed), 3);
    }

    #[test]
    fn delete_contents_spares_junction_targets() {
        let base = std::env::temp_dir().join(format!("vt-del-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let precious = base.join("precious");
        std::fs::create_dir_all(cache.join("sub")).unwrap();
        std::fs::create_dir_all(&precious).unwrap();
        std::fs::write(cache.join("sub/a.bin"), vec![0u8; 10_000]).unwrap();
        std::fs::write(cache.join("b.bin"), b"x").unwrap();
        std::fs::write(precious.join("keep.txt"), b"keep").unwrap();
        // A junction inside the cache pointing at a folder we must not touch.
        let st = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(cache.join("link"))
            .arg(&precious)
            .output()
            .unwrap();
        assert!(st.status.success(), "mklink failed");
        let (bytes, files) = measure(cache.to_str().unwrap(), 0);
        assert_eq!(files, 2);
        assert!(bytes >= 10_000);
        let r = delete_contents(cache.to_str().unwrap(), 0, false).unwrap();
        assert_eq!(r.skipped, 0);
        assert!(precious.join("keep.txt").exists(), "junction target untouched");
        assert!(cache.exists() && std::fs::read_dir(&cache).unwrap().next().is_none(), "cache emptied");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn delete_contents_keeps_new_and_read_only_files_as_asked() {
        let base = std::env::temp_dir().join(format!("vt-del-age-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("d/e")).unwrap();
        std::fs::write(base.join("d/e/new.txt"), b"new").unwrap();
        let ro = base.join("ro.txt");
        std::fs::write(&ro, b"ro").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();
        // Everything was written just now, so an hour's cutoff keeps it all, folders included.
        let r = delete_contents(base.to_str().unwrap(), now_unix() - 3600, false).unwrap();
        assert_eq!((r.deleted, r.skipped), (0, 0));
        assert!(base.join("d/e/new.txt").exists() && ro.exists());
        // Strict leaves the read-only file; the rest goes.
        let r = delete_contents(base.to_str().unwrap(), 0, true).unwrap();
        assert_eq!((r.deleted, r.skipped), (1, 1));
        assert!(ro.exists() && !base.join("d").exists());
        // Otherwise it goes too.
        let r = delete_contents(base.to_str().unwrap(), 0, false).unwrap();
        assert_eq!((r.deleted, r.skipped), (1, 0));
        assert!(std::fs::read_dir(&base).unwrap().next().is_none());
        std::fs::remove_dir(&base).unwrap();
    }

    #[test]
    fn unpacked_files_with_old_dates_count_as_new() {
        let base = std::env::temp_dir().join(format!("vt-del-unpacked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("empty")).unwrap();
        // What an installer does: writes a file, then gives it the date from the archive.
        let f = std::fs::File::create(base.join("setup.dll")).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(400 * 86400)).unwrap();
        drop(f);
        let p = base.to_str().unwrap();
        let cutoff = now_unix() - 86400;
        assert_eq!(measure(p, cutoff).1, 0);
        let r = delete_contents(p, cutoff, false).unwrap();
        assert_eq!((r.deleted, r.skipped), (0, 0));
        assert!(base.join("setup.dll").exists() && base.join("empty").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn delete_refuses_a_link_at_the_root() {
        let base = std::env::temp_dir().join(format!("vt-del-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let precious = base.join("shared-store");
        std::fs::create_dir_all(&precious).unwrap();
        std::fs::write(precious.join("keep.txt"), b"keep").unwrap();
        let nm = base.join("proj").join("node_modules");
        std::fs::create_dir_all(nm.parent().unwrap()).unwrap();
        let st = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&nm).arg(&precious).output().unwrap();
        assert!(st.status.success(), "mklink failed");
        assert!(delete_tree(nm.to_str().unwrap()).is_err(), "a junction is refused");
        assert!(delete_contents(nm.to_str().unwrap(), 0, false).is_err());
        assert!(precious.join("keep.txt").exists(), "junction target untouched");
        // Strict mode also refuses a real folder reached through a junction higher up.
        std::fs::create_dir_all(precious.join("sub")).unwrap();
        let via = nm.join("sub");
        assert!(delete_contents(via.to_str().unwrap(), 0, true).is_err(), "strict refuses a path through a junction");
        assert!(delete_contents(precious.join("sub").to_str().unwrap(), 0, true).is_ok(), "strict accepts the real path");
        std::fs::remove_dir(&nm).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn cloud_placeholders_are_not_links() {
        assert!(is_link_tag(0xA000_0003), "mount point / junction");
        assert!(is_link_tag(0xA000_000C), "symlink");
        assert!(!is_link_tag(0x9000_601A), "OneDrive placeholder");
        assert!(!is_link_tag(0x8000_0013), "dedup");
        assert_eq!(entry_flags(0x10 | 0x400, 0x9000_601A) & F_REPARSE, 0);
        assert_ne!(entry_flags(0x10 | 0x400, 0xA000_0003) & F_REPARSE, 0);
    }
}
