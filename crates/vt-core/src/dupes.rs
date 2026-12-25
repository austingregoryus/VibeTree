//! Duplicate files: files under a folder whose contents are byte-for-byte the same.
//!
//! Work is done in narrowing passes, so most files are never read:
//! 1. From the tree alone: files at or above a size floor, grouped by exact size. A size
//!    nobody else has can't be a duplicate.
//! 2. A quick check on each size collision: a hash of the first and last 64 KiB. Files no
//!    bigger than 128 KiB are read whole here and are done.
//! 3. A full hash of the files that still match.
//!
//! Hashes are BLAKE3 (256 bits), so two files with the same hash are treated as the same.
//!
//! Some files are never read:
//! - Cloud placeholders. Reading one downloads it, which nobody asked for. They are left
//!   out from the tree's flags and again when a file is opened, from its attributes.
//! - Links, junctions and other reparse points.
//! - Secondary hard-link names (`F_LINK_ALIAS`): another name of a file already counted.
//!
//! Hard links: two names of one file are not duplicates, and deleting one name frees
//! nothing. Each opened file's volume serial and file index identify it, so names of one
//! file collapse to one member. A member with other names ([`Member::linked`]) frees nothing
//! when deleted and isn't counted as reclaimable.
//!
//! Files are opened with read, write and delete sharing, so other programs keep working
//! with them while they are read. A file that can't be opened, or that changed since the
//! scan, is left out and counted.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8};

use rayon::prelude::*;

use crate::model::{F_CLOUD, F_DENIED, F_DIR, F_GONE, F_LINK_ALIAS, F_REPARSE, F_SHARED};
use crate::Tree;

/// Smallest file worth checking by default: 1 MiB.
pub const DEFAULT_MIN: u64 = 1 << 20;
/// Bytes read from each end of a file in the quick check.
pub const EDGE: u64 = 64 * 1024;
/// Groups returned at most; the rest are counted.
pub const MAX_GROUPS: usize = 500;
/// Reading threads. Enough to keep an SSD busy without thrashing a spinning disk.
pub const THREADS: usize = 6;

const CHUNK: usize = 1 << 20;

/// A file that may have duplicates, as the tree saw it.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: u32,
    pub path: String,
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
    /// The tree knows this file has other hard-link names.
    pub linked: bool,
}

#[derive(Debug, Default)]
pub struct Candidates {
    /// Files sharing their exact size with at least one other, smallest size first.
    pub list: Vec<Candidate>,
    /// Files at or above the floor, singletons included.
    pub considered: u64,
    /// Cloud placeholders at or above the floor, never read.
    pub cloud: u64,
}

/// Files under `focus` worth hashing: at least `min` bytes and sharing their size with
/// another. Runs under the tree lock, so only size collisions get their path built.
pub fn candidates(t: &Tree, focus: u32, min: u64) -> Candidates {
    let mut out = Candidates::default();
    let mut sized: Vec<(u64, u32)> = Vec::new();
    // `walk` already skips deleted subtrees.
    t.walk(focus, |i| {
        let f = t.flags(i);
        if f & F_DIR != 0 || f & (F_REPARSE | F_LINK_ALIAS) != 0 || t.size(i) < min.max(1) {
            return;
        }
        if f & F_CLOUD != 0 {
            out.cloud += 1;
            return;
        }
        out.considered += 1;
        sized.push((t.size(i), i));
    });
    sized.sort_unstable();
    let mut k = 0;
    while k < sized.len() {
        let size = sized[k].0;
        let end = k + sized[k..].iter().take_while(|x| x.0 == size).count();
        if end - k > 1 {
            for &(size, id) in &sized[k..end] {
                out.list.push(Candidate { id, path: t.path(id), size, alloc: t.alloc(id), mtime: t.mtime(id), linked: t.flags(id) & F_SHARED != 0 });
            }
        }
        k = end;
    }
    out
}

/// Live counters for a run. Cheap to read from another thread.
#[derive(Default)]
pub struct Progress {
    /// 1 quick check, 2 full compare.
    pub phase: AtomicU8,
    pub files: AtomicU64,
    pub files_total: AtomicU64,
    pub bytes: AtomicU64,
    pub bytes_total: AtomicU64,
    pub cancel: AtomicBool,
}

/// One file on disk: volume serial number and file index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileKey {
    pub volume: u32,
    pub index: u64,
}

pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// An open file, ready to read from the start.
pub struct Opened {
    pub key: Option<FileKey>,
    pub len: u64,
    /// Hard-link names the file has.
    pub links: u32,
    pub data: Box<dyn ReadSeek>,
}

/// Why a file was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Cloud placeholder or another special file; not read.
    Cloud,
    /// Its size or identity changed since the scan.
    Changed,
    /// Couldn't be opened or read; the OS error code when there is one.
    Failed(Option<i32>),
    Cancelled,
}

/// Opens files by path. [`Disk`] is the real one; tests use a fake.
pub trait Source: Sync {
    fn open(&self, path: &str) -> Result<Opened, Skip>;
}

/// The file system.
pub struct Disk;

impl Source for Disk {
    fn open(&self, path: &str) -> Result<Opened, Skip> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileAttributeTagInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let lp = OsString::from_wide(&crate::win::long_path(path));
        // Step 1: open with FILE_FLAG_OPEN_REPARSE_POINT so cloud placeholders are never
        // hydrated on open and links aren't followed.
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN)
            .open(&lp)
            .map_err(|e| Skip::Failed(e.raw_os_error()))?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
            return Err(Skip::Failed(Some(crate::win::last_error() as i32)));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(Skip::Changed);
        }
        let cloud = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        if info.dwFileAttributes & cloud != 0 {
            return Err(Skip::Cloud);
        }
        let key = FileKey { volume: info.dwVolumeSerialNumber, index: ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64 };
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    f.as_raw_handle(),
                    FileAttributeTagInfo,
                    (&mut tag_info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                    std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                )
            };
            if ok == 0 || crate::walk::is_link_tag(tag_info.ReparseTag) {
                return Err(Skip::Cloud);
            }
            // Step 2: WOF and hydrated cloud files cannot be read through a handle opened
            // with FILE_FLAG_OPEN_REPARSE_POINT (WOF returns 0 bytes). Re-open normally and
            // verify the FileKey and cloud attributes didn't change in between.
            drop(f);
            let f2 = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
                .open(&lp)
                .map_err(|e| Skip::Failed(e.raw_os_error()))?;
            let mut info2: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(f2.as_raw_handle(), &mut info2) } == 0 {
                return Err(Skip::Failed(Some(crate::win::last_error() as i32)));
            }
            if info2.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                return Err(Skip::Changed);
            }
            if info2.dwFileAttributes & cloud != 0 {
                return Err(Skip::Cloud);
            }
            let key2 = FileKey { volume: info2.dwVolumeSerialNumber, index: ((info2.nFileIndexHigh as u64) << 32) | info2.nFileIndexLow as u64 };
            if key2 != key {
                return Err(Skip::Changed);
            }
            f = f2;
            info = info2;
        }
        Ok(Opened {
            key: Some(key),
            len: ((info.nFileSizeHigh as u64) << 32) | info.nFileSizeLow as u64,
            links: info.nNumberOfLinks,
            data: Box::new(f),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: u32,
    pub path: String,
    pub alloc: u64,
    pub mtime: i64,
    /// The file has other hard-link names, so deleting this one frees nothing.
    pub linked: bool,
}

#[derive(Clone, Debug)]
pub struct Group {
    /// Logical size of each copy.
    pub size: u64,
    pub members: Vec<Member>,
}

impl Group {
    /// Bytes freed by deleting every copy but one, keeping the copy that frees least.
    /// Members with other hard-link names free nothing.
    pub fn reclaim(&self) -> u64 {
        if self.members.len() < 2 {
            return 0;
        }
        let free: u64 = self.members.iter().filter(|m| !m.linked).map(|m| m.alloc).sum();
        if self.members.iter().any(|m| m.linked) {
            free
        } else {
            free - self.members.iter().map(|m| m.alloc).min().unwrap_or(0)
        }
    }
}

/// What a run counted, for the log and the UI. Never paths.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Files that were opened (some more than once).
    pub hashed: u64,
    pub bytes_read: u64,
    /// Cloud placeholders and other special files seen at open time.
    pub cloud: u64,
    pub changed: u64,
    pub failed: u64,
    /// The most common OS error among `failed`, with its count.
    pub common_error: Option<(i32, u64)>,
    /// Extra names of one file, collapsed into one member.
    pub link_names: u64,
}

#[derive(Debug)]
pub struct Cancelled;

pub struct Found {
    /// Largest reclaimable first.
    pub groups: Vec<Group>,
    pub stats: Stats,
}

struct Tally {
    stats: Stats,
    codes: HashMap<i32, u64>,
}

impl Tally {
    fn skip(&mut self, s: Skip) {
        match s {
            Skip::Cloud => self.stats.cloud += 1,
            Skip::Changed => self.stats.changed += 1,
            Skip::Failed(code) => {
                self.stats.failed += 1;
                if let Some(c) = code {
                    *self.codes.entry(c).or_default() += 1;
                }
            }
            Skip::Cancelled => {}
        }
    }
    fn finish(mut self) -> Stats {
        self.stats.common_error = self.codes.into_iter().max_by_key(|&(c, n)| (n, std::cmp::Reverse(c)));
        self.stats
    }
}

fn read_full(r: &mut dyn ReadSeek, buf: &mut [u8], p: &Progress) -> Result<(), Skip> {
    r.read_exact(buf).map_err(|e| if e.kind() == std::io::ErrorKind::UnexpectedEof { Skip::Changed } else { Skip::Failed(e.raw_os_error()) })?;
    p.bytes.fetch_add(buf.len() as u64, Relaxed);
    Ok(())
}

fn open_checked(src: &impl Source, c: &Candidate) -> Result<Opened, Skip> {
    let f = src.open(&c.path)?;
    if f.len != c.size {
        return Err(Skip::Changed);
    }
    Ok(f)
}

/// The quick check: identity, and a hash of both ends (of everything, for small files).
fn quick(src: &impl Source, c: &Candidate, buf: &mut [u8], p: &Progress) -> Result<(Option<FileKey>, u32, [u8; 32]), Skip> {
    if p.cancel.load(Relaxed) {
        return Err(Skip::Cancelled);
    }
    let mut f = open_checked(src, c)?;
    let mut h = blake3::Hasher::new();
    if c.size <= 2 * EDGE {
        let slice = &mut buf[..c.size as usize];
        read_full(&mut *f.data, slice, p)?;
        h.update(slice);
    } else {
        let slice = &mut buf[..EDGE as usize];
        read_full(&mut *f.data, slice, p)?;
        h.update(slice);
        f.data.seek(SeekFrom::Start(c.size - EDGE)).map_err(|e| Skip::Failed(e.raw_os_error()))?;
        read_full(&mut *f.data, slice, p)?;
        h.update(slice);
    }
    p.files.fetch_add(1, Relaxed);
    Ok((f.key, f.links, *h.finalize().as_bytes()))
}

/// The full hash. `key` is what the quick check saw; a different file there now is a change.
fn full(src: &impl Source, c: &Candidate, key: Option<FileKey>, buf: &mut [u8], p: &Progress) -> Result<[u8; 32], Skip> {
    if p.cancel.load(Relaxed) {
        return Err(Skip::Cancelled);
    }
    let mut f = open_checked(src, c)?;
    if f.key != key {
        return Err(Skip::Changed);
    }
    let mut h = blake3::Hasher::new();
    let mut left = c.size;
    while left > 0 {
        if p.cancel.load(Relaxed) {
            return Err(Skip::Cancelled);
        }
        let n = left.min(buf.len() as u64) as usize;
        read_full(&mut *f.data, &mut buf[..n], p)?;
        h.update(&buf[..n]);
        left -= n as u64;
    }
    p.files.fetch_add(1, Relaxed);
    Ok(*h.finalize().as_bytes())
}

fn in_pool<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> R {
    match rayon::ThreadPoolBuilder::new().num_threads(threads.max(1)).thread_name(|i| format!("vt-dupes-{i}")).build() {
        Ok(pool) => pool.install(f),
        Err(_) => f(),
    }
}

/// Indexes of `keys` grouped by equal key, groups of two or more only, in first-seen order.
fn groups_of<K: std::hash::Hash + Eq>(keys: impl Iterator<Item = (usize, K)>) -> Vec<Vec<usize>> {
    let mut at: HashMap<K, usize> = HashMap::new();
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, k) in keys {
        let g = *at.entry(k).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        out[g].push(i);
    }
    out.retain(|g| g.len() > 1);
    out
}

fn keep_rank(m: &Member) -> (u8, u8, usize, String) {
    let low = m.path.to_ascii_lowercase();
    let noisy = low.contains("\\downloads\\") || low.contains("\\temp\\") || low.contains("\\tmp\\") || low.contains("\\desktop\\");
    // 0 = best to keep: hard-linked copy first (deleting frees 0 B), then non-Downloads/Temp, then shortest path, then alphabetical.
    (if m.linked { 0 } else { 1 }, if noisy { 1 } else { 0 }, m.path.len(), low)
}

fn group(cands: &[Candidate], idx: &[usize], linked: &[bool]) -> Group {
    let mut members: Vec<Member> = idx
        .iter()
        .map(|&i| {
            let c = &cands[i];
            Member { id: c.id, path: c.path.clone(), alloc: c.alloc, mtime: c.mtime, linked: linked[i] }
        })
        .collect();
    members.sort_by_cached_key(keep_rank);
    Group { size: cands[idx[0]].size, members }
}

/// Finds the duplicates among `cands` (from [`candidates`]), reading through `src` on
/// `threads` threads.
pub fn find(cands: &[Candidate], src: &impl Source, p: &Progress, threads: usize) -> Result<Found, Cancelled> {
    let mut tally = Tally { stats: Stats::default(), codes: HashMap::new() };

    // Reuse one pool for both phases, with thread-local read buffers and directory-contiguous order.
    in_pool(threads, || {
        let mut order: Vec<usize> = (0..cands.len()).collect();
        order.sort_unstable_by_key(|&i| cands[i].id);

        // Quick check.
        p.phase.store(1, Relaxed);
        p.files.store(0, Relaxed);
        p.bytes.store(0, Relaxed);
        p.files_total.store(cands.len() as u64, Relaxed);
        p.bytes_total.store(cands.iter().map(|c| c.size.min(2 * EDGE)).sum(), Relaxed);
        let quick_res: Vec<_> = order
            .par_iter()
            .map_init(|| vec![0u8; (2 * EDGE) as usize], |buf, &i| (i, quick(src, &cands[i], buf, p)))
            .collect();
        if p.cancel.load(Relaxed) {
            return Err(Cancelled);
        }
        tally.stats.hashed += cands.len() as u64;
        let mut ok: Vec<Option<(Option<FileKey>, [u8; 32])>> = vec![None; cands.len()];
        let mut linked: Vec<bool> = cands.iter().map(|c| c.linked).collect();
        // The first name seen of each file stands for all its names.
        let mut first: HashMap<FileKey, usize> = HashMap::new();
        for (i, r) in quick_res {
            match r {
                Ok((key, links, hash)) => {
                    if links > 1 {
                        linked[i] = true;
                    }
                    if let Some(k) = key {
                        if let Some(&j) = first.get(&k) {
                            linked[j] = true;
                            tally.stats.link_names += 1;
                            continue;
                        }
                        first.insert(k, i);
                    }
                    ok[i] = Some((key, hash));
                }
                Err(s) => {
                    tally.stats.hashed -= 1;
                    tally.skip(s);
                }
            }
        }
        let matched = groups_of(ok.iter().enumerate().filter_map(|(i, r)| r.map(|(_, h)| (i, (cands[i].size, h)))));

        // Small files were read whole: those groups are final.
        let (done, todo): (Vec<Vec<usize>>, Vec<Vec<usize>>) = matched.into_iter().partition(|g| cands[g[0]].size <= 2 * EDGE);
        let mut groups: Vec<Group> = done.iter().map(|g| group(cands, g, &linked)).collect();

        // Full compare (also in directory-contiguous id order).
        let mut todo: Vec<usize> = todo.into_iter().flatten().collect();
        todo.sort_unstable_by_key(|&i| cands[i].id);
        let bytes_quick = p.bytes.load(Relaxed);
        p.phase.store(2, Relaxed);
        p.files.store(0, Relaxed);
        p.files_total.store(todo.len() as u64, Relaxed);
        p.bytes.store(0, Relaxed);
        p.bytes_total.store(todo.iter().map(|&i| cands[i].size).sum(), Relaxed);
        let fulls: Vec<_> = todo
            .par_iter()
            .map_init(|| vec![0u8; CHUNK], |buf, &i| full(src, &cands[i], ok[i].and_then(|x| x.0), buf, p))
            .collect();
        if p.cancel.load(Relaxed) {
            return Err(Cancelled);
        }
        tally.stats.bytes_read = bytes_quick + p.bytes.load(Relaxed);
        tally.stats.hashed += todo.len() as u64;
        let mut hashed: Vec<(usize, (u64, [u8; 32]))> = Vec::with_capacity(todo.len());
        for (&i, r) in todo.iter().zip(fulls) {
            match r {
                Ok(h) => hashed.push((i, (cands[i].size, h))),
                Err(s) => {
                    tally.stats.hashed -= 1;
                    tally.skip(s);
                }
            }
        }
        groups.extend(groups_of(hashed.into_iter()).iter().map(|g| group(cands, g, &linked)));
        sort(&mut groups);
        Ok(Found { groups, stats: tally.finish() })
    })
}

fn sort(groups: &mut [Group]) {
    groups.sort_by(|a, b| b.reclaim().cmp(&a.reclaim()).then(b.size.cmp(&a.size)).then_with(|| a.members[0].path.cmp(&b.members[0].path)));
}

/// The groups to show.
pub struct Summary {
    pub groups: Vec<Group>,
    /// Groups left out to stay within the limit, the ones that free least.
    pub more: usize,
    pub more_reclaim: u64,
    /// Over every group, shown or not.
    pub reclaim: u64,
}

/// Drops members `keep` refuses (deleted since), then groups left with one copy, and
/// returns the `limit` groups that free most.
pub fn summarize(mut groups: Vec<Group>, keep: impl Fn(u32) -> bool, limit: usize) -> Summary {
    for g in &mut groups {
        g.members.retain(|m| keep(m.id));
    }
    groups.retain(|g| g.members.len() > 1);
    sort(&mut groups);
    let reclaim = groups.iter().map(Group::reclaim).sum();
    let rest = groups.split_off(limit.min(groups.len()));
    Summary { more: rest.len(), more_reclaim: rest.iter().map(Group::reclaim).sum(), reclaim, groups }
}

// ---- Duplicate folders ----

#[derive(Clone, Debug)]
pub struct FolderGroup {
    pub size: u64,
    pub files: u32,
    pub members: Vec<Member>,
}

impl FolderGroup {
    pub fn reclaim(&self) -> u64 {
        if self.members.len() < 2 {
            return 0;
        }
        let sum: u64 = self.members.iter().map(|m| m.alloc).sum();
        let max = self.members.iter().map(|m| m.alloc).max().unwrap_or(0);
        sum.saturating_sub(max)
    }
}

/// A folder that may have copies, with everything needed to read its files without the tree.
#[derive(Clone, Debug)]
pub struct FolderCandidate {
    pub member: Member,
    pub size: u64,
    pub files: u32,
    /// Each file below the folder: lowercased path below it, full path, size. Sorted.
    pub list: Vec<(String, String, u64)>,
}

/// Duplicate folders, step 1 of 2: folders under `focus` (at least `min` bytes) whose
/// names, sizes and layout match another's, in groups. From the tree alone, all files
/// counted (also those under `min`). Reads no files, but takes seconds on millions of them.
/// [`verify_folders`] then reads them without the lock.
pub fn folder_candidates(t: &Tree, focus: u32, min: u64) -> Vec<Vec<FolderCandidate>> {
    if (focus as usize) >= t.len() || t.is_gone(focus) || !t.is_dir(focus) {
        return vec![];
    }
    // Collect subtree preorder under focus.
    let mut nodes = Vec::new();
    let mut stack = vec![focus];
    while let Some(d) = stack.pop() {
        if t.flags(d) & (F_GONE | F_REPARSE) != 0 {
            continue;
        }
        nodes.push(d);
        if t.is_dir(d) {
            for c in t.children(d) {
                if t.flags(c) & F_GONE == 0 {
                    stack.push(c);
                }
            }
        }
    }

    // Only a folder with a twin of the same size and file count can match, so only those and
    // what is below them need a digest. `nodes` lists every folder before what is in it.
    let offered = |d: u32| d != focus && t.is_dir(d) && t.files(d) != 0 && t.alloc(d) >= min;
    let mut twins: HashMap<(u32, u64), u32> = HashMap::new();
    for &d in nodes.iter().filter(|&&d| offered(d)) {
        *twins.entry((t.files(d), t.size(d))).or_default() += 1;
    }
    let mut need = vec![false; t.len()];
    nodes.retain(|&d| {
        let inherited = d != focus && need[t.parent(d) as usize];
        need[d as usize] = inherited || (offered(d) && twins[&(t.files(d), t.size(d))] > 1);
        need[d as usize]
    });
    drop((twins, need));

    // Stage 1: bottom-up structural metadata digest.
    let mut clean = vec![false; t.len()];
    let mut sig: HashMap<u32, [u8; 32]> = HashMap::new();
    for &i in nodes.iter().rev() {
        let f = t.flags(i);
        if f & (F_DENIED | F_CLOUD | F_REPARSE) != 0 {
            continue;
        }
        if !t.is_dir(i) {
            clean[i as usize] = f & F_LINK_ALIAS == 0;
            continue;
        }
        let mut ok = true;
        let mut entries: Vec<(String, bool, u64, [u8; 32])> = Vec::new();
        for c in t.children(i) {
            if t.flags(c) & F_GONE != 0 {
                continue;
            }
            if !clean[c as usize] {
                ok = false;
                break;
            }
            let name_ci = t.name(c).to_ascii_lowercase();
            let is_dir = t.is_dir(c);
            let sub = if is_dir { sig.get(&c).copied().unwrap_or([0u8; 32]) } else { [0u8; 32] };
            entries.push((name_ci, is_dir, t.size(c), sub));
        }
        clean[i as usize] = ok;
        if ok && !entries.is_empty() {
            entries.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            let mut h = blake3::Hasher::new();
            for (n, is_dir, sz, sub) in &entries {
                h.update(n.as_bytes());
                h.update(&[*is_dir as u8]);
                h.update(&sz.to_le_bytes());
                if *is_dir {
                    h.update(sub);
                }
            }
            sig.insert(i, *h.finalize().as_bytes());
        }
    }

    // Group candidate folders by (files, size, meta_digest) and prune nested duplicates.
    let mut by_sig: HashMap<(u32, u64, [u8; 32]), Vec<u32>> = HashMap::new();
    for (&d, &dg) in &sig {
        if !offered(d) {
            continue;
        }
        by_sig.entry((t.files(d), t.size(d), dg)).or_default().push(d);
    }
    let mut matched_dirs: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for v in by_sig.values() {
        if v.len() > 1 {
            matched_dirs.extend(v.iter().copied());
        }
    }
    let mut cand_groups: Vec<Vec<u32>> = by_sig
        .into_values()
        .filter(|v| v.len() > 1)
        .filter(|v| !v.iter().all(|&d| matched_dirs.contains(&t.parent(d))))
        .collect();
    cand_groups.sort_by_key(|v| std::cmp::Reverse(t.alloc(v[0])));
    cand_groups.truncate(100);

    cand_groups
        .into_iter()
        .map(|dirs| {
            dirs.into_iter()
                .map(|d| {
                    let base = t.path(d);
                    let mut list: Vec<(String, String, u64)> = Vec::new();
                    t.walk(d, |c| {
                        if !t.is_dir(c) {
                            let full = t.path(c);
                            let rel = full.strip_prefix(&base).unwrap_or(&full).to_ascii_lowercase();
                            list.push((rel, full, t.size(c)));
                        }
                    });
                    list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                    FolderCandidate { member: Member { id: d, path: base, alloc: t.alloc(d), mtime: t.mtime(d), linked: false }, size: t.size(d), files: t.files(d), list }
                })
                .collect()
        })
        .collect()
}

/// Duplicate folders, step 2 of 2: reads every file in each group from
/// [`folder_candidates`] and keeps folders whose contents match byte for byte (by BLAKE3).
/// Needs no tree, so it runs without the tree lock. A folder with a file that can't be
/// read, or that changed size, is left out.
pub fn verify_folders(groups: Vec<Vec<FolderCandidate>>, src: &impl Source, p: &Progress) -> Result<Vec<FolderGroup>, Cancelled> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; CHUNK];
    if !groups.is_empty() {
        // Progress restarts for this pass, as a whole-file compare.
        let all = || groups.iter().flatten().flat_map(|d| &d.list);
        p.phase.store(2, Relaxed);
        p.files.store(0, Relaxed);
        p.files_total.store(all().count() as u64, Relaxed);
        p.bytes.store(0, Relaxed);
        p.bytes_total.store(all().map(|f| f.2).sum(), Relaxed);
    }
    for dirs in groups {
        if p.cancel.load(Relaxed) {
            return Err(Cancelled);
        }
        let mut by_content: HashMap<[u8; 32], Vec<FolderCandidate>> = HashMap::new();
        for d in dirs {
            let mut dh = blake3::Hasher::new();
            let mut ok = true;
            for (rel, path, sz) in &d.list {
                if p.cancel.load(Relaxed) {
                    return Err(Cancelled);
                }
                let Ok(mut opened) = src.open(path) else {
                    ok = false;
                    break;
                };
                if opened.len != *sz {
                    ok = false;
                    break;
                }
                let mut fh = blake3::Hasher::new();
                let mut left = *sz;
                while left > 0 {
                    if p.cancel.load(Relaxed) {
                        return Err(Cancelled);
                    }
                    let n = left.min(buf.len() as u64) as usize;
                    if read_full(&mut *opened.data, &mut buf[..n], p).is_err() {
                        ok = false;
                        break;
                    }
                    fh.update(&buf[..n]);
                    left -= n as u64;
                }
                if !ok {
                    break;
                }
                p.files.fetch_add(1, Relaxed);
                dh.update(rel.as_bytes());
                dh.update(fh.finalize().as_bytes());
            }
            if ok {
                by_content.entry(*dh.finalize().as_bytes()).or_default().push(d);
            }
        }
        for verified in by_content.into_values() {
            if verified.len() < 2 {
                continue;
            }
            let (size, files) = (verified[0].size, verified[0].files);
            let mut members: Vec<Member> = verified.into_iter().map(|d| d.member).collect();
            members.sort_by_cached_key(keep_rank);
            out.push(FolderGroup { size, files, members });
        }
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.reclaim()));
    Ok(out)
}

// ---- Hard-link deduplication ----

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct HardlinkReport {
    pub linked: Vec<(u32, String)>,
    pub freed: u64,
    pub skipped: Vec<(String, String)>,
    /// For the UI when anything was linked: what linking means for those files.
    pub note: String,
}

/// Linked files are no longer copies; this says so plainly.
pub const HARDLINK_NOTE: &str = "These copies are now one file with several names. Editing it under any of its names changes it under all of them.";

fn is_hardlink_blocked(path: &str, onedrive: &[String]) -> bool {
    let low = path.trim_end_matches('\\').to_ascii_lowercase();
    let blocked_parts = [
        "\\windows\\",
        "\\program files\\",
        "\\program files (x86)\\",
        "\\programdata\\",
        "\\appdata\\",
        "\\users\\public\\",
        "\\$recycle.bin\\",
        "\\system volume information\\",
        "\\.git\\",
    ];
    if blocked_parts.iter().any(|p| low.contains(p)) {
        return true;
    }
    onedrive.iter().any(|r| {
        let rl = r.trim_end_matches('\\').to_ascii_lowercase();
        !rl.is_empty() && (low == rl || low.starts_with(&format!("{rl}\\")))
    })
}

/// The owner and access list of an open file, as far as hard-link merging cares.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSecurity {
    /// Owner SID, like `S-1-5-21-…`.
    owner: String,
    /// The access list in SDDL form. Linked names share one access list, so a target is
    /// only replaced when its list is the same as the kept file's.
    dacl: String,
    /// Whether an allow entry gives write, permission or ownership rights to anyone other
    /// than `me`, SYSTEM or Administrators, or the file has no access list at all.
    others_can_write: bool,
}

/// The SID of the account VibeTree runs as.
fn current_user_sid() -> Option<String> {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let _g = crate::win::Handle(tok);
        let mut len = 0u32;
        GetTokenInformation(tok, TokenUser, std::ptr::null_mut(), 0, &mut len);
        if len == 0 {
            return None;
        }
        // u64 storage keeps TOKEN_USER aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as *mut _, len, &mut len) == 0 {
            return None;
        }
        sid_string((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid)
    }
}

fn sid_string(sid: windows_sys::Win32::Security::PSID) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    unsafe {
        let mut s: *mut u16 = std::ptr::null_mut();
        if sid.is_null() || ConvertSidToStringSidW(sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        Some(out)
    }
}

/// Reads the owner and access list of a file through a handle opened with read access.
/// `None` when they can't be read, or the list holds an entry type this doesn't know.
fn file_security(h: windows_sys::Win32::Foundation::HANDLE, me: &str) -> Option<FileSecurity> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    // FILE_WRITE_DATA, FILE_APPEND_DATA, FILE_WRITE_EA, FILE_WRITE_ATTRIBUTES, WRITE_DAC,
    // WRITE_OWNER, GENERIC_ALL, GENERIC_WRITE. DELETE is left out: it only removes one name.
    const WRITE_BITS: u32 = 0x2 | 0x4 | 0x10 | 0x100 | 0x40000 | 0x80000 | 0x1000_0000 | 0x4000_0000;
    const SYSTEM: &str = "S-1-5-18";
    const ADMINS: &str = "S-1-5-32-544";
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    unsafe {
        if GetSecurityInfo(h, SE_FILE_OBJECT, what, &mut owner, std::ptr::null_mut(), &mut dacl, std::ptr::null_mut(), &mut sd) != 0 {
            return None;
        }
        let result = (|| {
            let owner = sid_string(owner)?;
            let mut others_can_write = dacl.is_null();
            if !dacl.is_null() {
                for i in 0..(*dacl).AceCount as u32 {
                    let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
                    if GetAce(dacl, i, &mut ace) == 0 {
                        return None;
                    }
                    let hdr = &*(ace as *const ACE_HEADER);
                    // INHERIT_ONLY_ACE entries apply to children only.
                    if hdr.AceFlags & 0x8 != 0 {
                        continue;
                    }
                    match hdr.AceType {
                        // ACCESS_ALLOWED_ACE_TYPE
                        0 => {
                            let a = ace as *const ACCESS_ALLOWED_ACE;
                            let sid = sid_string(std::ptr::addr_of!((*a).SidStart) as PSID)?;
                            if (*a).Mask & WRITE_BITS != 0 && sid != me && sid != SYSTEM && sid != ADMINS {
                                others_can_write = true;
                            }
                        }
                        // ACCESS_DENIED_ACE_TYPE only takes rights away.
                        1 => {}
                        _ => return None,
                    }
                }
            }
            let mut s: *mut u16 = std::ptr::null_mut();
            if ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut s, std::ptr::null_mut()) == 0 {
                return None;
            }
            let n = (0..).take_while(|&i| *s.add(i) != 0).count();
            let dacl = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
            LocalFree(s as _);
            Some(FileSecurity { owner, dacl, others_can_write })
        })();
        LocalFree(sd as _);
        result
    }
}

fn is_ntfs_handle(h: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    let mut fs = [0u16; 32];
    let ok = unsafe {
        GetVolumeInformationByHandleW(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), fs.as_mut_ptr(), fs.len() as u32)
    };
    if ok == 0 {
        return false;
    }
    let len = fs.iter().position(|&c| c == 0).unwrap_or(fs.len());
    String::from_utf16_lossy(&fs[..len]).eq_ignore_ascii_case("NTFS")
}

fn has_extra_streams(lp: &[u16]) -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard, WIN32_FIND_STREAM_DATA};
    let mut z = lp.to_vec();
    z.push(0);
    let mut data: WIN32_FIND_STREAM_DATA = unsafe { std::mem::zeroed() };
    let h = unsafe { FindFirstStreamW(z.as_ptr(), FindStreamInfoStandard, (&mut data as *mut WIN32_FIND_STREAM_DATA).cast(), 0) };
    if h == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut count = 0u32;
    loop {
        count += 1;
        if count > 1 {
            unsafe { FindClose(h) };
            return true;
        }
        if unsafe { FindNextStreamW(h, (&mut data as *mut WIN32_FIND_STREAM_DATA).cast()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    false
}

fn hash_file_handle(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    loop {
        let n = f.read(buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(*h.finalize().as_bytes())
}

/// Replaces each `(id, path)` in `targets` with an NTFS hard link to `canonical`, on the
/// same volume. Every path stays, but afterwards they are all names of ONE file, not
/// copies: editing the file through any of its names changes it under every name. The
/// bytes of each replaced copy are freed.
///
/// Each target is checked to still match `canonical` byte for byte. It is renamed to a
/// backup, the link takes its name, and before the backup is deleted both the backup and
/// `canonical` are hashed again (with writers shut out). If either changed meanwhile the
/// link is removed, the backup goes back, and the target is skipped as "changed while
/// linking"; when `canonical` changed, the remaining targets are skipped too.
/// Never uses `ReplaceFileW` (which mutates `canonical`'s ACL).
pub fn hardlink_replace(canonical: &str, targets: &[(u32, String)], onedrive: &[String]) -> anyhow::Result<HardlinkReport> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ,
    };

    anyhow::ensure!(!crate::win::is_elevated(), "Hard-link deduplication runs only as a standard user.");
    anyhow::ensure!(!is_hardlink_blocked(canonical, onedrive), "Canonical file is in a protected or cloud-synced folder.");

    let mut report = HardlinkReport::default();
    let canon_lp = crate::win::long_path(canonical);
    let canon_os = OsString::from_wide(&canon_lp);
    let mut cf = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&canon_os)?;
    let mut cinfo: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    anyhow::ensure!(unsafe { GetFileInformationByHandle(cf.as_raw_handle(), &mut cinfo) } != 0, "Could not inspect canonical file.");
    anyhow::ensure!(is_ntfs_handle(cf.as_raw_handle()), "Hard-link deduplication requires an NTFS volume.");
    let bad_attr = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    anyhow::ensure!(cinfo.dwFileAttributes & bad_attr == 0, "Canonical file cannot be hard-linked (encrypted, cloud, or reparse point).");
    // Every linked name shares the kept file's owner, access list and content, so whoever can
    // change the kept file could change all of them.
    let me = current_user_sid().ok_or_else(|| anyhow::anyhow!("Could not read the current account."))?;
    let csec = file_security(cf.as_raw_handle(), &me).ok_or_else(|| anyhow::anyhow!("Could not read the permissions of the copy being kept."))?;
    anyhow::ensure!(csec.owner == me, "The copy being kept belongs to another account, so it can't be the one every copy links to.");
    anyhow::ensure!(!csec.others_can_write, "Other accounts can change the copy being kept, so linking to it would let them change every copy.");
    let mut link_count = cinfo.nNumberOfLinks;
    let canon_size = ((cinfo.nFileSizeHigh as u64) << 32) | cinfo.nFileSizeLow as u64;
    let canon_key = FileKey { volume: cinfo.dwVolumeSerialNumber, index: ((cinfo.nFileIndexHigh as u64) << 32) | cinfo.nFileIndexLow as u64 };
    let mut buf = vec![0u8; CHUNK];
    let canon_hash = hash_file_handle(&mut cf, &mut buf)?;
    drop(cf);

    let mut canon_changed = false;
    for (id, target) in targets {
        if target.eq_ignore_ascii_case(canonical) {
            continue;
        }
        if canon_changed {
            report.skipped.push((target.clone(), "Not linked: the copy being kept changed while linking".into()));
            continue;
        }
        if link_count >= 1020 {
            report.skipped.push((target.clone(), "NTFS hard-link limit (1023) reached for this file".into()));
            continue;
        }
        if is_hardlink_blocked(target, onedrive) {
            report.skipped.push((target.clone(), "Inside a protected or cloud-synced folder".into()));
            continue;
        }
        let t_lp = crate::win::long_path(target);
        if has_extra_streams(&t_lp) {
            report.skipped.push((target.clone(), "Has alternate data streams".into()));
            continue;
        }
        let t_os = OsString::from_wide(&t_lp);
        let mut tf = match std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&t_os) {
            Ok(f) => f,
            Err(_) => {
                report.skipped.push((target.clone(), "Could not open exclusively for verification".into()));
                continue;
            }
        };
        let mut tinfo: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(tf.as_raw_handle(), &mut tinfo) } == 0 {
            report.skipped.push((target.clone(), "Could not inspect file".into()));
            continue;
        }
        if tinfo.dwFileAttributes & (bad_attr | FILE_ATTRIBUTE_READONLY) != 0 {
            report.skipped.push((target.clone(), "Read-only, encrypted, cloud, or reparse point".into()));
            continue;
        }
        match file_security(tf.as_raw_handle(), &me) {
            Some(s) if s.owner == csec.owner && s.dacl == csec.dacl => {}
            Some(_) => {
                report.skipped.push((target.clone(), "Has a different owner or permissions than the copy being kept".into()));
                continue;
            }
            None => {
                report.skipped.push((target.clone(), "Could not read its permissions".into()));
                continue;
            }
        }
        if tinfo.dwVolumeSerialNumber != canon_key.volume {
            report.skipped.push((target.clone(), "On a different volume".into()));
            continue;
        }
        let tkey = FileKey { volume: tinfo.dwVolumeSerialNumber, index: ((tinfo.nFileIndexHigh as u64) << 32) | tinfo.nFileIndexLow as u64 };
        if tkey == canon_key || tinfo.nNumberOfLinks > 1 {
            report.skipped.push((target.clone(), "Already hard-linked".into()));
            continue;
        }
        let tsize = ((tinfo.nFileSizeHigh as u64) << 32) | tinfo.nFileSizeLow as u64;
        if tsize != canon_size {
            report.skipped.push((target.clone(), "File size changed since scan".into()));
            continue;
        }
        match hash_file_handle(&mut tf, &mut buf) {
            Ok(h) if h == canon_hash => {}
            _ => {
                report.skipped.push((target.clone(), "File content changed since scan".into()));
                continue;
            }
        }
        drop(tf);

        let tag = format!("{}-{id}", std::process::id());
        match swap_in_link(canonical, target, &tag, &canon_hash, &mut buf, &mut || {}) {
            Ok(backup_deleted) => {
                link_count += 1;
                if backup_deleted {
                    report.freed += canon_size;
                }
                report.linked.push((*id, target.clone()));
            }
            Err(SwapFail::Target(why)) => report.skipped.push((target.clone(), why)),
            Err(SwapFail::Canonical(why)) => {
                report.skipped.push((target.clone(), why));
                canon_changed = true;
            }
        }
    }
    if !report.linked.is_empty() {
        report.note = HARDLINK_NOTE.into();
    }
    Ok(report)
}

/// Why [`swap_in_link`] left a target as it was.
#[derive(Debug, PartialEq, Eq)]
enum SwapFail {
    Target(String),
    /// The kept file changed: no other target should be linked to it either.
    Canonical(String),
}

/// Puts a hard link to `canonical` in place of `target`, both already found equal to
/// `expect`. Without `ReplaceFileW` (which mutates `canonical`'s ACL):
/// 1. a temporary hard link to `canonical` next to `target`,
/// 2. `target` renamed to a backup, 3. the link renamed to `target`,
/// 4. the backup and `canonical` hashed again through handles that shut out writers; if
///    either changed since `expect`, the link is removed and the backup put back,
/// 5. the backup deleted while those handles are still open, so nothing can write to it
///    between the check and the delete.
///
/// `ok`: whether the backup was deleted (its bytes freed). `before_check` runs between
/// steps 3 and 4 (tests change files there).
fn swap_in_link(canonical: &str, target: &str, tag: &str, expect: &[u8; 32], buf: &mut [u8], before_check: &mut dyn FnMut()) -> Result<bool, SwapFail> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{CreateHardLinkW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ};

    let os = |p: &str| OsString::from_wide(&crate::win::long_path(p));
    let (t_os, tmp_path, bak_path) = (os(target), format!("{target}.vtlink-{tag}"), format!("{target}.vtbak-{tag}"));
    let (tmp_os, bak_os) = (os(&tmp_path), os(&bak_path));
    let mut canon_z = crate::win::long_path(canonical);
    canon_z.push(0);
    let mut tmp_z = crate::win::long_path(&tmp_path);
    tmp_z.push(0);
    if unsafe { CreateHardLinkW(tmp_z.as_ptr(), canon_z.as_ptr(), std::ptr::null()) } == 0 {
        return Err(SwapFail::Target(format!("CreateHardLinkW failed (error {})", crate::win::last_error())));
    }
    if std::fs::rename(&t_os, &bak_os).is_err() {
        let _ = std::fs::remove_file(&tmp_os);
        return Err(SwapFail::Target("File is in use".into()));
    }
    if std::fs::rename(&tmp_os, &t_os).is_err() {
        let _ = std::fs::rename(&bak_os, &t_os);
        let _ = std::fs::remove_file(&tmp_os);
        return Err(SwapFail::Target("Could not place hard link".into()));
    }
    before_check();

    // Read and delete sharing only: a program that has the file open for writing makes the
    // open fail, which counts as changed.
    let open_locked = |p: &OsString| std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(p);
    let mut same = |p: &OsString| -> (bool, Option<std::fs::File>) {
        match open_locked(p) {
            Ok(mut f) => (matches!(hash_file_handle(&mut f, buf), Ok(h) if h == *expect), Some(f)),
            Err(_) => (false, None),
        }
    };
    let (bak_same, bak_h) = same(&bak_os);
    let (canon_same, canon_h) = same(&os(canonical));
    if bak_same && canon_same {
        let deleted = std::fs::remove_file(&bak_os).is_ok();
        drop((bak_h, canon_h));
        return Ok(deleted);
    }
    drop((bak_h, canon_h));
    // Undo: drop the link's name at `target` and put the original back.
    let restored = std::fs::remove_file(&t_os).is_ok() && std::fs::rename(&bak_os, &t_os).is_ok();
    let why = if restored {
        "Changed while linking. Left as it was.".to_string()
    } else {
        format!("Changed while linking, and couldn't be put back. The original is kept as {bak_path}")
    };
    Err(if canon_same { SwapFail::Target(why) } else { SwapFail::Canonical(why) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RawTree, NONE};
    use crate::ScanMeta;
    use std::io::Write;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Files in memory, keyed by path; `key` stands for the volume serial and file index.
    #[derive(Default)]
    struct Fake {
        files: HashMap<String, (Vec<u8>, Option<FileKey>, u32)>,
        cloud: Vec<String>,
        opens: AtomicU64,
    }

    impl Fake {
        fn add(&mut self, path: &str, data: Vec<u8>, index: u64) {
            self.files.insert(path.to_string(), (data, Some(FileKey { volume: 1, index }), 1));
        }
    }

    impl Source for Fake {
        fn open(&self, path: &str) -> Result<Opened, Skip> {
            self.opens.fetch_add(1, Relaxed);
            if self.cloud.iter().any(|c| c == path) {
                return Err(Skip::Cloud);
            }
            let (data, key, links) = self.files.get(path).ok_or(Skip::Failed(Some(2)))?;
            Ok(Opened { key: *key, len: data.len() as u64, links: *links, data: Box::new(std::io::Cursor::new(data.clone())) })
        }
    }

    fn bytes(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    fn cand(id: u32, path: &str, size: u64) -> Candidate {
        Candidate { id, path: path.into(), size, alloc: size, mtime: id as i64, linked: false }
    }

    fn run(cands: &[Candidate], src: &Fake) -> Found {
        find(cands, src, &Progress::default(), 2).unwrap()
    }

    fn paths(g: &Group) -> Vec<&str> {
        g.members.iter().map(|m| m.path.as_str()).collect()
    }

    #[test]
    fn candidates_skip_what_must_not_be_read() {
        let mut r = RawTree::default();
        let mb = 1 << 20;
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let d = r.push(0, &w("d"), F_DIR, 0, 0, 0);
        r.push(d, &w("a.bin"), 0, 3 * mb, 3 * mb, 1);
        r.push(d, &w("b.bin"), 0, 3 * mb, 3 * mb, 2);
        r.push(d, &w("cloud.bin"), F_CLOUD, 3 * mb, 0, 3);
        r.push(d, &w("link"), F_REPARSE, 3 * mb, 0, 4);
        r.push(d, &w("alias.bin"), F_LINK_ALIAS, 3 * mb, 0, 5);
        r.push(d, &w("shared.bin"), F_SHARED, 3 * mb, 3 * mb, 6);
        r.push(d, &w("lonely.bin"), 0, 5 * mb, 5 * mb, 7);
        r.push(d, &w("small1"), 0, 100, 4096, 8);
        r.push(d, &w("small2"), 0, 100, 4096, 9);
        let other = r.push(0, &w("other"), F_DIR, 0, 0, 0);
        r.push(other, &w("c.bin"), 0, 3 * mb, 3 * mb, 10);
        let t = Tree::from_raw(r, ScanMeta::default());
        let d = t.find_path("C:\\d").unwrap();

        let c = candidates(&t, d, DEFAULT_MIN);
        let mut names: Vec<String> = c.list.iter().map(|c| c.path.clone()).collect();
        names.sort();
        assert_eq!(names, ["C:\\d\\a.bin", "C:\\d\\b.bin", "C:\\d\\shared.bin"], "focus only; cloud, links, aliases, singletons and small files out");
        assert_eq!(c.cloud, 1);
        assert_eq!(c.considered, 4, "a, b, shared, lonely");
        assert!(c.list.iter().find(|c| c.path.ends_with("shared.bin")).unwrap().linked);

        let all = candidates(&t, 0, 50);
        assert_eq!(all.list.len(), 6, "a, b, shared, c and both small files");
    }

    #[test]
    fn narrows_by_ends_then_whole_content() {
        let n = 300_000;
        let base = bytes(n, 1);
        let mut middle = base.clone();
        middle[n / 2] ^= 0xFF; // same ends, different middle
        let mut end = base.clone();
        end[n - 1] ^= 0xFF; // differs in the last 64 KiB
        let mut f = Fake::default();
        f.add("C:\\a", base.clone(), 1);
        f.add("C:\\b", base.clone(), 2);
        f.add("C:\\c", middle, 3);
        f.add("C:\\d", end, 4);
        f.add("C:\\e", base, 5);
        let cands: Vec<Candidate> = ["C:\\a", "C:\\b", "C:\\c", "C:\\d", "C:\\e"].iter().enumerate().map(|(k, p)| cand(k as u32 + 1, p, n as u64)).collect();
        let found = run(&cands, &f);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(paths(&found.groups[0]), ["C:\\a", "C:\\b", "C:\\e"]);
        assert_eq!(found.groups[0].reclaim(), 2 * n as u64);
        // 5 quick checks, then a, b, c and e read whole; d fell out at the quick check.
        assert_eq!(f.opens.load(Relaxed), 9);
        assert_eq!(found.stats.hashed, 9);
        assert_eq!(found.stats.bytes_read, 5 * 2 * EDGE + 4 * n as u64);
    }

    /// The real file system: sharing flags, identity and link counts through Win32.
    #[test]
    fn disk_reads_real_files_and_sees_hard_links() {
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("vt-dupes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _gone = Gone(dir.clone());
        let n = 200_000;
        let base = bytes(n, 5);
        let mut middle = base.clone();
        middle[n / 2] ^= 1;
        let mut last = base.clone();
        last[n - 1] ^= 1;
        let p = |s: &str| dir.join(s).to_string_lossy().into_owned();
        std::fs::write(p("a"), &base).unwrap();
        std::fs::write(p("b"), &base).unwrap();
        std::fs::write(p("c"), &middle).unwrap();
        std::fs::write(p("d"), &last).unwrap();
        std::fs::hard_link(p("a"), p("a-link")).unwrap();
        // Another program holding a file open for writing doesn't stop the read.
        let _held = std::fs::OpenOptions::new().append(true).open(p("b")).unwrap();
        let cands: Vec<Candidate> = ["a", "a-link", "b", "c", "d"].iter().enumerate().map(|(k, s)| cand(k as u32 + 1, &p(s), n as u64)).collect();
        let found = find(&cands, &Disk, &Progress::default(), 2).unwrap();
        assert_eq!(found.groups.len(), 1, "{:?}", found.groups);
        let g = &found.groups[0];
        assert_eq!(paths(g), [p("a"), p("b")]);
        assert!(g.members[0].linked, "a has two names");
        assert!(!g.members[1].linked);
        assert_eq!(g.reclaim(), n as u64);
        assert_eq!(found.stats.link_names, 1);
        assert_eq!((found.stats.failed, found.stats.changed, found.stats.cloud), (0, 0, 0));
    }

    #[test]
    fn small_files_are_settled_by_the_quick_check() {
        let mut f = Fake::default();
        f.add("C:\\x1", bytes(5000, 7), 1);
        f.add("C:\\x2", bytes(5000, 7), 2);
        f.add("C:\\y", bytes(5000, 8), 3);
        let cands = vec![cand(1, "C:\\x1", 5000), cand(2, "C:\\x2", 5000), cand(3, "C:\\y", 5000)];
        let found = run(&cands, &f);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(paths(&found.groups[0]), ["C:\\x1", "C:\\x2"]);
        assert_eq!(f.opens.load(Relaxed), 3, "no second read");
    }

    #[test]
    fn names_of_one_file_are_not_duplicates() {
        let data = bytes(200_000, 3);
        let mut f = Fake::default();
        // a and b are two names of one file; c is a real copy.
        f.add("C:\\a", data.clone(), 9);
        f.add("C:\\b", data.clone(), 9);
        f.add("C:\\only1", bytes(10_000, 1), 4);
        f.add("C:\\only2", bytes(10_000, 1), 4);
        let cands = vec![cand(1, "C:\\a", 200_000), cand(2, "C:\\b", 200_000), cand(3, "C:\\only1", 10_000), cand(4, "C:\\only2", 10_000)];
        let found = run(&cands, &f);
        assert!(found.groups.is_empty(), "two names of one file collapse to one member: {:?}", found.groups);
        assert_eq!(found.stats.link_names, 2);

        f.add("C:\\c", data, 10);
        let mut cands = cands;
        cands.push(cand(5, "C:\\c", 200_000));
        let found = run(&cands, &f);
        assert_eq!(found.groups.len(), 1);
        let g = &found.groups[0];
        assert_eq!(paths(g), ["C:\\a", "C:\\c"]);
        assert!(g.members[0].linked, "a has another name, so deleting it frees nothing");
        assert!(!g.members[1].linked);
        assert_eq!(g.reclaim(), 200_000, "keep a (frees nothing anyway), delete c");
    }

    #[test]
    fn link_count_from_the_file_marks_members() {
        let mut f = Fake::default();
        f.add("C:\\a", bytes(9000, 1), 1);
        f.add("C:\\b", bytes(9000, 1), 2);
        f.files.get_mut("C:\\a").unwrap().2 = 2; // another name outside the scan
        f.files.get_mut("C:\\b").unwrap().2 = 3;
        let found = run(&[cand(1, "C:\\a", 9000), cand(2, "C:\\b", 9000)], &f);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(found.groups[0].reclaim(), 0, "every copy has other names: nothing to reclaim");
    }

    #[test]
    fn unreadable_changed_and_cloud_files_are_counted_and_left_out() {
        let mut f = Fake::default();
        let d = bytes(4000, 2);
        f.add("C:\\a", d.clone(), 1);
        f.add("C:\\b", d.clone(), 2);
        f.add("C:\\c", d.clone(), 3);
        f.add("C:\\grew", bytes(4500, 2), 4);
        f.cloud.push("C:\\cloud".into());
        let cands = vec![cand(1, "C:\\a", 4000), cand(2, "C:\\b", 4000), cand(3, "C:\\c", 4000), cand(4, "C:\\grew", 4000), cand(5, "C:\\cloud", 4000), cand(6, "C:\\gone", 4000)];
        let found = run(&cands, &f);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(found.groups[0].members.len(), 3);
        let s = &found.stats;
        assert_eq!((s.failed, s.changed, s.cloud), (1, 1, 1));
        assert_eq!(s.common_error, Some((2, 1)));
        assert_eq!(s.hashed, 3);
    }

    #[test]
    fn cancel_stops_the_run() {
        let mut f = Fake::default();
        f.add("C:\\a", bytes(4000, 2), 1);
        f.add("C:\\b", bytes(4000, 2), 2);
        let p = Progress::default();
        p.cancel.store(true, Relaxed);
        assert!(find(&[cand(1, "C:\\a", 4000), cand(2, "C:\\b", 4000)], &f, &p, 2).is_err());
        assert_eq!(f.opens.load(Relaxed), 0);
    }

    #[test]
    fn summary_sorts_caps_and_drops_deleted_members() {
        let m = |id: u32, alloc: u64| Member { id, path: format!("C:\\{id}"), alloc, mtime: 0, linked: false };
        let groups = vec![
            Group { size: 10, members: vec![m(1, 10), m(2, 10)] },
            Group { size: 50, members: vec![m(3, 50), m(4, 50), m(5, 50)] },
            Group { size: 30, members: vec![m(6, 30), m(7, 30)] },
            Group { size: 99, members: vec![m(8, 99), m(9, 99)] },
        ];
        // Member 9 was deleted since: its group has one copy left and goes.
        let s = summarize(groups, |id| id != 9, 2);
        assert_eq!(s.groups.iter().map(|g| g.size).collect::<Vec<_>>(), [50, 30]);
        assert_eq!(s.reclaim, 100 + 30 + 10);
        assert_eq!((s.more, s.more_reclaim), (1, 10));
    }

    #[test]
    fn folders_match_by_layout_then_content_and_cancel_is_reported() {
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let f = r.push(0, &w("f"), F_DIR, 0, 0, 0);
        let mut src = Fake::default();
        let mut index = 0;
        for (dir, seed) in [("a", 1u8), ("b", 1), ("c", 2)] {
            let d = r.push(f, &w(dir), F_DIR, 0, 0, 0);
            for file in ["x.bin", "y.bin"] {
                r.push(d, &w(file), 0, 5000, 8192, 1);
                index += 1;
                src.add(&format!("C:\\f\\{dir}\\{file}"), bytes(5000, seed), index);
            }
        }
        let t = Tree::from_raw(r, ScanMeta::default());
        let focus = t.find_path("C:\\f").unwrap();
        let cands = folder_candidates(&t, focus, 1);
        assert_eq!(cands.len(), 1, "a, b and c look alike from the tree");
        assert_eq!(cands[0].len(), 3);
        assert_eq!(cands[0][0].list.len(), 2);

        let groups = verify_folders(cands.clone(), &src, &Progress::default()).unwrap();
        assert_eq!(groups.len(), 1, "c's contents differ");
        let mut names: Vec<&str> = groups[0].members.iter().map(|m| m.path.as_str()).collect();
        names.sort();
        assert_eq!(names, ["C:\\f\\a", "C:\\f\\b"]);
        assert_eq!(groups[0].files, 2);

        let p = Progress::default();
        p.cancel.store(true, Relaxed);
        assert!(verify_folders(cands, &src, &p).is_err(), "a cancel is not an empty success");
    }

    /// The swap step on real files in a temp folder this test makes and removes.
    #[test]
    fn file_security_reads_the_owner_and_compares_access_lists() {
        use std::os::windows::io::AsRawHandle;
        let dir = std::env::temp_dir().join(format!("vt-sec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), b"x").unwrap();
        std::fs::write(dir.join("b"), b"x").unwrap();
        let me = current_user_sid().unwrap();
        assert!(me.starts_with("S-1-5-"));
        let a = file_security(std::fs::File::open(dir.join("a")).unwrap().as_raw_handle(), &me).unwrap();
        let b = file_security(std::fs::File::open(dir.join("b")).unwrap().as_raw_handle(), &me).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // A new file in the user's temp folder is theirs, and siblings inherit one access list.
        assert_eq!(a.owner, me);
        assert_eq!(a, b);
        assert!(is_hardlink_blocked("C:\\Users\\Public\\Videos\\clip.mp4", &[]));
    }

    #[test]
    fn link_swap_rolls_back_when_a_file_changes_meanwhile() {
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("vt-link-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _gone = Gone(dir.clone());
        let p = |s: &str| dir.join(s).to_string_lossy().into_owned();
        let data = bytes(100_000, 4);
        let expect = *blake3::hash(&data).as_bytes();
        let mut buf = vec![0u8; CHUNK];
        let leftovers = || std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".vt")).count();

        // Untouched: linked, backup gone, and the two names are one file.
        std::fs::write(p("keep"), &data).unwrap();
        std::fs::write(p("t1"), &data).unwrap();
        assert_eq!(swap_in_link(&p("keep"), &p("t1"), "a", &expect, &mut buf, &mut || {}), Ok(true));
        assert_eq!(leftovers(), 0);
        std::fs::OpenOptions::new().append(true).open(p("keep")).unwrap().write_all(b"!").unwrap();
        assert_eq!(std::fs::read(p("t1")).unwrap().len(), data.len() + 1, "one file under two names");
        std::fs::write(p("keep"), &data).unwrap();

        // The target is written to after the swap: put back with the new bytes.
        std::fs::write(p("t2"), &data).unwrap();
        let bak = format!("{}.vtbak-b", p("t2"));
        let r = swap_in_link(&p("keep"), &p("t2"), "b", &expect, &mut buf, &mut || std::fs::OpenOptions::new().append(true).open(&bak).unwrap().write_all(b"new").unwrap());
        assert!(matches!(r, Err(SwapFail::Target(_))), "{r:?}");
        assert_eq!(std::fs::read(p("t2")).unwrap().len(), data.len() + 3);
        assert_eq!(std::fs::read(p("keep")).unwrap(), data);
        assert_eq!(leftovers(), 0);

        // The kept file is written to: the target is put back as it was, and the caller stops.
        std::fs::write(p("t3"), &data).unwrap();
        let r = swap_in_link(&p("keep"), &p("t3"), "c", &expect, &mut buf, &mut || std::fs::OpenOptions::new().append(true).open(p("keep")).unwrap().write_all(b"!").unwrap());
        assert!(matches!(r, Err(SwapFail::Canonical(_))), "{r:?}");
        assert_eq!(std::fs::read(p("t3")).unwrap(), data);
        assert_eq!(leftovers(), 0);
    }
}
