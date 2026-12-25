//! Scan history and "what grew". After each scan a pruned copy of the tree is kept in a
//! history folder; a later scan of the same folder is compared against one of those copies.
//!
//! A history entry keeps every folder of at least [`MIN_DIR`] and every file of at least
//! [`MIN_FILE`]. Smaller entries are folded into their folder, so folder totals stay exact
//! and an entry stays a few MB even for a whole drive. File counts are not kept.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::{lower, RawTree, ScanMeta, Tree, F_GONE, NONE};
use crate::snapshot;

/// Smallest folder a history entry keeps by name.
pub const MIN_DIR: u64 = 1 << 20;
/// Smallest file a history entry keeps by name.
pub const MIN_FILE: u64 = 16 << 20;
/// Entries kept for each scanned folder; older ones are deleted.
pub const KEEP_PER_ROOT: usize = 12;
/// Most bytes the history folder may hold; the oldest entries go first.
pub const MAX_BYTES: u64 = 512 << 20;
/// Smallest growth [`Diff::hotspots`] reports.
pub const MIN_SPOT: u64 = 64 << 20;

/// Whether a history entry keeps `i` by name.
fn kept(t: &Tree, i: u32) -> bool {
    t.alloc(i) >= if t.is_dir(i) { MIN_DIR } else { MIN_FILE }
}

/// The tree as a history entry keeps it: folders of at least [`MIN_DIR`], files of at least
/// [`MIN_FILE`], and deleted entries dropped. A folder's smaller entries become part of the
/// folder itself, so every folder keeps its size.
pub fn prune(t: &Tree) -> Tree {
    let mut r = RawTree::default();
    let mut stack = vec![(0u32, NONE)];
    while let Some((i, parent)) = stack.pop() {
        let kids: Vec<u32> = t.children(i).filter(|&c| t.flags(c) & F_GONE == 0 && kept(t, c)).collect();
        let (mut size, mut alloc) = (t.size(i), t.alloc(i));
        for &c in &kids {
            size = size.saturating_sub(t.size(c));
            alloc = alloc.saturating_sub(t.alloc(c));
        }
        let id = r.push(parent, t.name_wide(i), t.flags(i) & !F_GONE, size, alloc, t.mtime(i));
        stack.extend(kids.into_iter().rev().map(|c| (c, id)));
    }
    Tree::from_raw(r, t.meta.clone())
}

/// One saved scan.
pub struct Entry {
    /// The file name inside the history folder.
    pub id: String,
    pub meta: ScanMeta,
    pub bytes: u64,
}

/// Same folder, whatever the case or a trailing backslash.
pub fn same_root(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\').to_lowercase() == b.trim_end_matches('\\').to_lowercase()
}

/// File-name prefix for a scanned folder: FNV-1a of its lowercase path.
fn key(root: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in root.trim_end_matches('\\').to_lowercase().bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// `(key, started)` of a history file name, `<16 hex>-<digits>.vts`. Anything else isn't ours.
fn parse_id(id: &str) -> Option<(&str, i64)> {
    let stem = id.strip_suffix(".vts")?;
    let (k, t) = stem.split_once('-')?;
    let ok = k.len() == 16 && k.bytes().all(|b| b.is_ascii_hexdigit()) && !t.is_empty() && t.len() <= 18 && t.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| (k, t.parse().unwrap_or(0)))
}

/// Our history files in `dir`: (path, key, started, bytes).
fn files(dir: &Path) -> Vec<(PathBuf, String, i64, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (k, started) = parse_id(&name)?;
            let md = e.metadata().ok().filter(|m| m.is_file())?;
            Some((e.path(), k.to_string(), started, md.len()))
        })
        .collect()
}

/// Saves a pruned tree (see [`prune`]) as a history entry, then trims the history.
pub fn save(dir: &Path, pruned: &Tree) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let id = format!("{}-{}.vts", key(&pruned.meta.root_path), pruned.meta.started.max(0));
    snapshot::save(pruned, &dir.join(id))?;
    retain(dir);
    Ok(())
}

/// Keeps the newest [`KEEP_PER_ROOT`] entries of each folder and at most [`MAX_BYTES`] in all.
/// Also removes half-written entries left by a crash.
pub fn retain(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().into_string().unwrap_or_default();
            if name.strip_suffix(".part").and_then(parse_id).is_some() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let mut all = files(dir);
    // Newest first, so what is dropped below is always the oldest.
    all.sort_by(|a, b| b.2.cmp(&a.2));
    let mut per: HashMap<String, usize> = HashMap::new();
    let mut total = 0u64;
    for (path, k, _, bytes) in all {
        let n = per.entry(k).or_default();
        *n += 1;
        if *n > KEEP_PER_ROOT || total.saturating_add(bytes) > MAX_BYTES {
            let _ = std::fs::remove_file(path);
        } else {
            total += bytes;
        }
    }
}

/// Saved scans of `root`, newest first.
pub fn list(dir: &Path, root: &str) -> Vec<Entry> {
    let want = key(root);
    let mut v: Vec<Entry> = files(dir)
        .into_iter()
        .filter(|f| f.1 == want)
        .filter_map(|(path, _, _, bytes)| {
            let meta = snapshot::read_meta(&path).ok().filter(|m| same_root(&m.root_path, root))?;
            Some(Entry { id: path.file_name()?.to_string_lossy().into_owned(), meta, bytes })
        })
        .collect();
    v.sort_by(|a, b| b.meta.started.cmp(&a.meta.started));
    v
}

/// The most recent entry of any folder.
pub fn latest(dir: &Path) -> Option<String> {
    let (path, ..) = files(dir).into_iter().max_by_key(|f| f.2)?;
    Some(path.file_name()?.to_string_lossy().into_owned())
}

/// Bytes the history folder holds.
pub fn size(dir: &Path) -> u64 {
    files(dir).iter().map(|f| f.3).sum()
}

/// Deletes every history entry. Other files in `dir` are left alone.
pub fn clear(dir: &Path) -> std::io::Result<()> {
    let mut first = Ok(());
    for (path, ..) in files(dir) {
        if let Err(e) = std::fs::remove_file(path) {
            if first.is_ok() {
                first = Err(e);
            }
        }
    }
    first
}

/// Loads the entry named `id`, which must be a history file name.
pub fn load(dir: &Path, id: &str) -> anyhow::Result<Tree> {
    anyhow::ensure!(parse_id(id).is_some(), "not a history entry");
    snapshot::load(&dir.join(id))
}

/// No match in the earlier scan.
const UNSEEN: u64 = u64::MAX;

/// An entry of the earlier scan that the newer one doesn't have.
pub struct Removed {
    pub name: String,
    pub alloc: u64,
    pub dir: bool,
}

/// One line of [`Diff::rows`]. `old` is `None` for a new entry, `new` for a removed one.
pub struct Row {
    /// The node in the newer tree, if it has one.
    pub id: Option<u32>,
    pub name: String,
    pub dir: bool,
    pub old: Option<u64>,
    pub new: Option<u64>,
}

impl Row {
    pub fn delta(&self) -> i64 {
        sub(self.new.unwrap_or(0), self.old.unwrap_or(0))
    }
}

/// A folder where growth is concentrated: `here` is its growth that none of its subfolders
/// accounts for on its own, `total` all of it.
pub struct Spot {
    pub id: u32,
    pub here: i64,
    pub total: i64,
}

fn sub(a: u64, b: u64) -> i64 {
    (a as i128 - b as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// A newer tree compared with an earlier one of the same folder, by node of the newer tree.
/// Node ids stay valid while the newer tree does; entries deleted from it after the
/// comparison count as removed.
pub struct Diff {
    pub base: ScanMeta,
    /// The earlier scan's bytes on disk for each node of the newer tree, or [`UNSEEN`].
    old: Vec<u64>,
    /// For each matched folder, the earlier scan's bytes in entries too small to keep.
    rest: HashMap<u32, u64>,
    /// For each matched folder, what the earlier scan had there and the newer one doesn't.
    removed: HashMap<u32, Vec<Removed>>,
}

fn fold(name: &[u16]) -> Vec<u16> {
    name.iter().map(|&c| lower(c)).collect()
}

/// Matches `new` against `old` folder by folder, by name (ignoring case). A file and a folder
/// with the same name don't match: one was removed and the other is new.
pub fn diff(old: &Tree, new: &Tree) -> Diff {
    let mut d = Diff { base: old.meta.clone(), old: vec![UNSEEN; new.len()], rest: HashMap::new(), removed: HashMap::new() };
    if old.is_empty() || new.is_empty() {
        return d;
    }
    d.old[0] = old.alloc(0);
    let mut stack = vec![(0u32, 0u32)];
    let mut by_name: HashMap<Vec<u16>, (u32, bool)> = HashMap::new();
    while let Some((n, o)) = stack.pop() {
        by_name.clear();
        let mut rest = old.alloc(o);
        for c in old.children(o) {
            rest = rest.saturating_sub(old.alloc(c));
            by_name.insert(fold(old.name_wide(c)), (c, false));
        }
        d.rest.insert(n, rest);
        for c in new.children(n) {
            if new.flags(c) & F_GONE != 0 {
                continue;
            }
            if let Some(e) = by_name.get_mut(&fold(new.name_wide(c))) {
                if !e.1 && old.is_dir(e.0) == new.is_dir(c) {
                    e.1 = true;
                    d.old[c as usize] = old.alloc(e.0);
                    if new.is_dir(c) {
                        stack.push((c, e.0));
                    }
                }
            }
        }
        let gone: Vec<Removed> = by_name.values().filter(|e| !e.1).map(|&(c, _)| Removed { name: old.name(c), alloc: old.alloc(c), dir: old.is_dir(c) }).collect();
        if !gone.is_empty() {
            d.removed.insert(n, gone);
        }
    }
    d
}

impl Diff {
    /// The earlier scan's bytes for `i`, or `None` if it had no such entry.
    pub fn old_of(&self, i: u32) -> Option<u64> {
        self.old.get(i as usize).copied().filter(|&v| v != UNSEEN)
    }

    /// Bytes `i` gained since the earlier scan (negative when it shrank).
    pub fn delta(&self, t: &Tree, i: u32) -> i64 {
        let now = if t.is_gone(i) { 0 } else { t.alloc(i) };
        sub(now, self.old_of(i).unwrap_or(0))
    }

    /// What changed directly inside folder `i`, largest growth first. Entries too small to
    /// keep in history and without a match are summed in the second value, the "other files"
    /// line, so the rows always add up to the folder's change.
    pub fn rows(&self, t: &Tree, i: u32) -> (Vec<Row>, Row) {
        let mut rows = Vec::new();
        let mut other = Row { id: None, name: String::new(), dir: false, old: self.rest.get(&i).copied().filter(|&v| v > 0), new: None };
        let mut small = 0u64;
        for c in t.children(i) {
            let old = self.old_of(c);
            if t.flags(c) & F_GONE != 0 {
                // Deleted since the scan; still a change from the earlier one.
                if old.is_some() {
                    rows.push(Row { id: None, name: t.name(c), dir: t.is_dir(c), old, new: None });
                }
                continue;
            }
            if old.is_some() || kept(t, c) {
                rows.push(Row { id: Some(c), name: t.name(c), dir: t.is_dir(c), old, new: Some(t.alloc(c)) });
            } else {
                small = small.saturating_add(t.alloc(c));
            }
        }
        if let Some(gone) = self.removed.get(&i) {
            rows.extend(gone.iter().map(|g| Row { id: None, name: g.name.clone(), dir: g.dir, old: Some(g.alloc), new: None }));
        }
        other.new = (small > 0).then_some(small);
        rows.sort_by(|a, b| b.delta().cmp(&a.delta()).then_with(|| a.name.cmp(&b.name)));
        (rows, other)
    }

    /// Up to `n` folders under `i` (itself included) where growth is concentrated, largest
    /// first. A folder is listed when it grew by at least the floor (64 MB, or 1% of the
    /// growth of `i`) beyond what its own growing subfolders account for.
    pub fn hotspots(&self, t: &Tree, i: u32, n: usize) -> Vec<Spot> {
        let floor = (MIN_SPOT as i64).max(self.delta(t, i) / 100);
        let mut out = Vec::new();
        let mut stack = vec![i];
        while let Some(d) = stack.pop() {
            // Children are pushed only when they grew enough; the folder asked about is
            // looked into even if it shrank overall.
            let total = self.delta(t, d);
            if !t.is_dir(d) {
                continue;
            }
            let mut here = total;
            for c in t.children(d) {
                if t.flags(c) & F_GONE == 0 && t.is_dir(c) {
                    let dc = self.delta(t, c);
                    if dc >= floor {
                        here = here.saturating_sub(dc);
                        stack.push(c);
                    } else if t.alloc(c) >= floor as u64 {
                        // A net-shrinking folder can still hide a growing subfolder inside it.
                        stack.push(c);
                    }
                }
            }
            if here >= floor {
                out.push(Spot { id: d, here, total });
            }
        }
        out.sort_by(|a, b| b.here.cmp(&a.here));
        out.truncate(n);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    const MB: u64 = 1 << 20;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Builds a tree from `(parent index, name, is_dir, alloc)`; index 0 is the root `D:\x`.
    fn tree(nodes: &[(u32, &str, bool, u64)]) -> Tree {
        let mut r = RawTree::default();
        r.push(NONE, &w("D:\\x"), F_DIR, 0, 0, 0);
        for &(p, name, dir, alloc) in nodes {
            r.push(p, &w(name), if dir { F_DIR } else { 0 }, alloc, alloc, 0);
        }
        Tree::from_raw(r, ScanMeta { root_path: "D:\\x".into(), mode: "walk".into(), started: 100, ..Default::default() })
    }

    #[test]
    fn latest_is_the_newest_of_any_folder() {
        let dir = std::env::temp_dir().join(format!("vt-latest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(latest(&dir), None, "no history yet");
        for (root, started) in [("C:\\", 100), ("D:\\x", 900), ("C:\\", 500)] {
            let mut t = tree(&[]);
            t.meta.root_path = root.into();
            t.meta.started = started;
            save(&dir, &t).unwrap();
        }
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let t = load(&dir, &latest(&dir).unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((t.meta.root_path.as_str(), t.meta.started), ("D:\\x", 900));
    }

    #[test]
    fn prune_drops_small_entries_and_keeps_folder_totals() {
        let t = tree(&[(0, "a", true, 0), (1, "big.bin", false, 20 * MB), (1, "s.txt", false, MB), (0, "tiny", true, 0), (4, "t.txt", false, 4096)]);
        let p = prune(&t);
        assert_eq!(p.alloc(0), t.alloc(0));
        assert!(p.find_path("D:\\x\\a\\big.bin").is_some());
        assert!(p.find_path("D:\\x\\a\\s.txt").is_none(), "small file folded in");
        assert!(p.find_path("D:\\x\\tiny").is_none(), "small folder folded in");
        assert_eq!(p.alloc(p.find_path("D:\\x\\a").unwrap()), 21 * MB);
    }

    #[test]
    fn diff_finds_growth_shrink_new_and_removed() {
        let old = prune(&tree(&[(0, "Grew", true, 0), (1, "v.bin", false, 20 * MB), (0, "Shrank", true, 0), (3, "w.bin", false, 40 * MB), (0, "Gone", true, 0), (5, "g.bin", false, 30 * MB)]));
        let new = tree(&[
            (0, "grew", true, 0), // case differs
            (1, "v.bin", false, 50 * MB),
            (0, "Shrank", true, 0),
            (3, "w.bin", false, 16 * MB),
            (0, "Fresh", true, 0),
            (5, "f.bin", false, 2 * MB),
            (0, "note.txt", false, 4096),
        ]);
        let d = diff(&old, &new);
        let id = |p: &str| new.find_path(p).unwrap();
        assert_eq!(d.delta(&new, id("D:\\x\\grew")), (30 * MB) as i64);
        assert_eq!(d.delta(&new, id("D:\\x\\Shrank")), -((24 * MB) as i64));
        assert_eq!(d.old_of(id("D:\\x\\Fresh")), None);
        let (rows, other) = d.rows(&new, 0);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["grew", "Fresh", "Shrank", "Gone"]);
        assert_eq!(rows[3].new, None);
        assert_eq!(rows[3].old, Some(30 * MB));
        assert_eq!(other.new, Some(4096), "the small new file is in the other line");
        let sum: i64 = rows.iter().map(Row::delta).sum::<i64>() + other.delta();
        assert_eq!(sum, d.delta(&new, 0), "rows add up to the folder's change");
    }

    #[test]
    fn a_file_replaced_by_a_folder_is_removed_and_new() {
        let old = prune(&tree(&[(0, "x", false, 20 * MB)]));
        let new = tree(&[(0, "x", true, 0), (1, "y.bin", false, 20 * MB)]);
        let d = diff(&old, &new);
        let (rows, _) = d.rows(&new, 0);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.dir && r.old.is_none()));
        assert!(rows.iter().any(|r| !r.dir && r.new.is_none()));
    }

    #[test]
    fn entries_deleted_after_the_scan_count_as_removed() {
        let old = prune(&tree(&[(0, "a", true, 0), (1, "b.bin", false, 20 * MB)]));
        let mut new = tree(&[(0, "a", true, 0), (1, "b.bin", false, 20 * MB)]);
        let d = diff(&old, &new);
        let a = new.find_path("D:\\x\\a").unwrap();
        new.remove(a);
        assert_eq!(d.delta(&new, 0), -((20 * MB) as i64));
        let (rows, _) = d.rows(&new, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].new), (None, None));
    }

    #[test]
    fn hotspots_point_at_where_growth_is() {
        let old = prune(&tree(&[(0, "a", true, 0), (1, "b", true, 0), (2, "old.bin", false, 20 * MB)]));
        let new = tree(&[
            (0, "a", true, 0),
            (1, "b", true, 0),
            (2, "old.bin", false, 20 * MB),
            (2, "new.bin", false, 500 * MB),
            (1, "c", true, 0),
            (5, "c.bin", false, 100 * MB),
            (1, "d", true, 0),
            (7, "d.bin", false, 10 * MB),
        ]);
        let d = diff(&old, &new);
        let spots = d.hotspots(&new, 0, 10);
        let paths: Vec<String> = spots.iter().map(|s| new.path(s.id)).collect();
        assert_eq!(paths, ["D:\\x\\a\\b", "D:\\x\\a\\c"]);
        assert_eq!(spots[0].here, (500 * MB) as i64);
    }

    #[test]
    fn hotspots_show_growth_when_the_folder_shrank_overall() {
        let old = prune(&tree(&[(0, "Old", true, 0), (1, "o.bin", false, 500 * MB), (0, "Downloads", true, 0)]));
        let new = tree(&[(0, "Downloads", true, 0), (1, "d.bin", false, 200 * MB)]);
        let d = diff(&old, &new);
        assert!(d.delta(&new, 0) < 0);
        let spots = d.hotspots(&new, 0, 10);
        let paths: Vec<String> = spots.iter().map(|s| new.path(s.id)).collect();
        assert_eq!(paths, ["D:\\x\\Downloads"]);
    }

    #[test]
    fn history_lists_trims_and_clears() {
        let dir = std::env::temp_dir().join(format!("vt-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut t = prune(&tree(&[(0, "a.bin", false, 20 * MB)]));
        for s in 0..(KEEP_PER_ROOT as i64 + 3) {
            t.meta.started = 1000 + s;
            save(&dir, &t).unwrap();
        }
        let mut other = prune(&tree(&[]));
        other.meta.root_path = "E:\\".into();
        save(&dir, &other).unwrap();
        std::fs::write(dir.join("notes.txt"), "keep me").unwrap();

        let l = list(&dir, "d:\\X\\");
        assert_eq!(l.len(), KEEP_PER_ROOT);
        assert_eq!(l[0].meta.started, 1000 + KEEP_PER_ROOT as i64 + 2, "newest first");
        assert_eq!(list(&dir, "E:\\").len(), 1);
        assert!(load(&dir, &l[0].id).is_ok());
        assert!(load(&dir, "..\\notes.txt").is_err());
        assert!(load(&dir, "notes.txt").is_err());

        clear(&dir).unwrap();
        assert_eq!(size(&dir), 0);
        assert!(dir.join("notes.txt").exists(), "only history files are deleted");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
