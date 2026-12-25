//! The scanned file tree.
//!
//! Scanners produce a [`RawTree`]: flat nodes with parent pointers, in any order.
//! [`Tree::from_raw`] turns that into a compact columnar arena where every
//! directory's children are contiguous and sorted largest-first, and where each
//! directory carries its subtree totals. The layout is fixed after that; removals
//! only flag nodes and adjust totals, so use [`Tree::children_sorted`] when order matters.

use std::ops::Range;

pub const F_DIR: u16 = 1;
/// Junction or symlink. Never traversed.
pub const F_REPARSE: u16 = 2;
/// Directory that could not be read (access denied, gone, …).
pub const F_DENIED: u16 = 4;
pub const F_HIDDEN: u16 = 8;
pub const F_SYSTEM: u16 = 16;
/// Cloud placeholder (OneDrive etc.). Its data may not be on this disk.
pub const F_CLOUD: u16 = 32;
pub const F_COMPRESSED: u16 = 64;
pub const F_SPARSE: u16 = 128;
/// Secondary hard link. Its bytes are counted under another path.
pub const F_LINK_ALIAS: u16 = 256;
/// Deleted after the scan. Hidden from views; its bytes were subtracted from every ancestor.
pub const F_GONE: u16 = 512;
/// A file with other hard-link names; this name carries its bytes (see [`F_LINK_ALIAS`]).
/// Deleting this name doesn't free them while another name remains.
pub const F_SHARED: u16 = 1024;
/// WOF/CompactOS-compressed file (`IO_REPARSE_TAG_WOF`, `0x8000_0017`).
pub const F_WOF: u16 = 2048;

pub const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
pub struct RawNode {
    pub parent: u32,
    pub name_off: u32,
    pub name_len: u32,
    pub flags: u16,
    pub size: u64,
    pub alloc: u64,
    /// Last write time, Unix seconds.
    pub mtime: i64,
}

/// Scanner output. Node 0 is the root and its name is the display path of the scan target.
#[derive(Default)]
pub struct RawTree {
    pub names: Vec<u16>,
    pub nodes: Vec<RawNode>,
}

impl RawTree {
    pub fn push(&mut self, parent: u32, name: &[u16], flags: u16, size: u64, alloc: u64, mtime: i64) -> u32 {
        let id = self.nodes.len() as u32;
        let name_off = self.names.len() as u32;
        self.names.extend_from_slice(name);
        self.nodes.push(RawNode { parent, name_off, name_len: name.len() as u32, flags, size, alloc, mtime });
        id
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ScanMeta {
    /// What was scanned, as the user would type it: `C:\`, `D:\Projects`, `\\nas\media`.
    pub root_path: String,
    /// "mft" (fast, read the file table) or "walk" (folder by folder).
    pub mode: String,
    /// Unix seconds when the scan started.
    pub started: i64,
    pub duration_ms: u64,
    /// Folders that could not be read.
    pub denied: u64,
    /// Volume capacity and free bytes at scan time, when known.
    pub volume_total: u64,
    pub volume_free: u64,
}

pub struct Tree {
    pub meta: ScanMeta,
    names: Vec<u16>,
    name_off: Vec<u32>,
    name_len: Vec<u16>,
    parent: Vec<u32>,
    first_child: Vec<u32>,
    n_children: Vec<u32>,
    size: Vec<u64>,
    alloc: Vec<u64>,
    files: Vec<u32>,
    mtime: Vec<i64>,
    flags: Vec<u16>,
    /// What [`Tree::main_kind`] has worked out: 0 for not yet, otherwise the kind plus two (1 for none).
    kinds: std::sync::OnceLock<Box<[std::sync::atomic::AtomicU8]>>,
}

impl Tree {
    /// The file category (see `analyze::Cat`) that takes the most space under folder `i`, 255
    /// when nothing there takes any. Walks the folder the first time and remembers the answer.
    pub fn main_kind(&self, i: u32) -> u8 {
        use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
        let slot = &self.kinds.get_or_init(|| (0..self.len()).map(|_| AtomicU8::new(0)).collect())[i as usize];
        let known = slot.load(Relaxed);
        if known != 0 {
            return known.wrapping_sub(2);
        }
        let mut sums = [0u64; crate::analyze::CAT_NAMES.len()];
        self.walk(i, |c| {
            if !self.is_dir(c) {
                sums[crate::analyze::category_of(self, c) as usize] += self.alloc(c);
            }
        });
        // The first of equals, so the answer doesn't depend on order.
        let (kind, most) = sums.iter().enumerate().rev().max_by_key(|&(_, b)| b).unwrap_or((0, &0));
        let kind = if *most == 0 { 255 } else { kind as u8 };
        slot.store(kind.wrapping_add(2), Relaxed);
        kind
    }

    /// Builds the arena. Nodes unreachable from node 0 (orphans, cycles) are dropped.
    pub fn from_raw(raw: RawTree, meta: ScanMeta) -> Tree {
        let n = raw.nodes.len();
        assert!(n > 0, "raw tree has no root");
        let nodes = &raw.nodes;

        // Child lists in CSR form.
        let mut start = vec![0u32; n + 1];
        for (i, nd) in nodes.iter().enumerate().skip(1) {
            let p = nd.parent as usize;
            if p < n && p != i {
                start[p + 1] += 1;
            }
        }
        for i in 0..n {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut kids = vec![0u32; start[n] as usize];
        for (i, nd) in nodes.iter().enumerate().skip(1) {
            let p = nd.parent as usize;
            if p < n && p != i {
                kids[fill[p] as usize] = i as u32;
                fill[p] += 1;
            }
        }
        drop(fill);

        // Preorder from the root, guarding against cycles.
        let mut seen = vec![false; n];
        let mut pre: Vec<u32> = Vec::with_capacity(n);
        let mut stack = vec![0u32];
        seen[0] = true;
        while let Some(i) = stack.pop() {
            pre.push(i);
            for &c in &kids[start[i as usize] as usize..start[i as usize + 1] as usize] {
                if !seen[c as usize] {
                    seen[c as usize] = true;
                    stack.push(c);
                }
            }
        }

        // Subtree totals: walk preorder backwards so children finish before parents.
        let mut size = vec![0u64; n];
        let mut alloc = vec![0u64; n];
        let mut files = vec![0u32; n];
        let mut mtime = vec![0i64; n];
        for &i in &pre {
            let nd = &nodes[i as usize];
            size[i as usize] = nd.size;
            alloc[i as usize] = nd.alloc;
            files[i as usize] = if nd.flags & F_DIR == 0 { 1 } else { 0 };
            mtime[i as usize] = nd.mtime;
        }
        for &i in pre.iter().rev().take(pre.len().saturating_sub(1)) {
            let p = nodes[i as usize].parent as usize;
            size[p] = size[p].saturating_add(size[i as usize]);
            alloc[p] = alloc[p].saturating_add(alloc[i as usize]);
            files[p] = files[p].saturating_add(files[i as usize]);
            if mtime[i as usize] > mtime[p] && nodes[p].flags & F_DIR != 0 {
                mtime[p] = mtime[i as usize];
            }
        }

        // Breadth-first renumbering: each directory's children become one contiguous,
        // largest-first block.
        let reach = pre.len();
        drop(pre);
        let mut order: Vec<u32> = Vec::with_capacity(reach);
        order.push(0);
        let mut t = Tree {
            meta,
            names: Vec::with_capacity(raw.names.len()),
            name_off: Vec::with_capacity(reach),
            name_len: Vec::with_capacity(reach),
            parent: vec![NONE; reach],
            first_child: vec![0; reach],
            n_children: vec![0; reach],
            size: Vec::with_capacity(reach),
            alloc: Vec::with_capacity(reach),
            files: Vec::with_capacity(reach),
            mtime: Vec::with_capacity(reach),
            flags: Vec::with_capacity(reach),
            kinds: Default::default(),
        };
        let name_of = |i: u32| {
            let nd = &nodes[i as usize];
            &raw.names[nd.name_off as usize..(nd.name_off + nd.name_len) as usize]
        };
        let mut i = 0usize;
        let mut buf: Vec<u32> = Vec::new();
        while i < order.len() {
            let old = order[i];
            buf.clear();
            buf.extend(
                kids[start[old as usize] as usize..start[old as usize + 1] as usize]
                    .iter()
                    .copied()
                    .filter(|&c| seen[c as usize]),
            );
            buf.sort_unstable_by(|&a, &b| {
                (alloc[b as usize], size[b as usize])
                    .cmp(&(alloc[a as usize], size[a as usize]))
                    .then_with(|| name_of(a).cmp(name_of(b)))
            });
            t.first_child[i] = order.len() as u32;
            t.n_children[i] = buf.len() as u32;
            for &c in &buf {
                t.parent[order.len()] = i as u32;
                order.push(c);
                // A node is only queued once: `seen` guarantees one parent edge per node.
                seen[c as usize] = false;
            }
            let nm = name_of(old);
            t.name_off.push(t.names.len() as u32);
            t.name_len.push(nm.len().min(u16::MAX as usize) as u16);
            t.names.extend_from_slice(&nm[..nm.len().min(u16::MAX as usize)]);
            t.size.push(size[old as usize]);
            t.alloc.push(alloc[old as usize]);
            t.files.push(files[old as usize]);
            t.mtime.push(mtime[old as usize]);
            t.flags.push(nodes[old as usize].flags);
            i += 1;
        }
        t
    }

    pub fn len(&self) -> usize {
        self.size.len()
    }
    pub fn is_empty(&self) -> bool {
        self.size.is_empty()
    }
    pub fn name_wide(&self, i: u32) -> &[u16] {
        let o = self.name_off[i as usize] as usize;
        &self.names[o..o + self.name_len[i as usize] as usize]
    }
    pub fn name(&self, i: u32) -> String {
        String::from_utf16_lossy(self.name_wide(i))
    }
    pub fn parent(&self, i: u32) -> u32 {
        self.parent[i as usize]
    }
    pub fn children(&self, i: u32) -> Range<u32> {
        let f = self.first_child[i as usize];
        f..f + self.n_children[i as usize]
    }
    pub fn n_kids(&self, i: u32) -> u32 {
        self.n_children[i as usize]
    }
    pub fn size(&self, i: u32) -> u64 {
        self.size[i as usize]
    }
    pub fn alloc(&self, i: u32) -> u64 {
        self.alloc[i as usize]
    }
    /// Space actually used on disk, the number VibeTree ranks by. Scanners that
    /// cannot see allocation (some network shares) store the logical size here.
    pub fn disk(&self, i: u32) -> u64 {
        self.alloc[i as usize]
    }
    pub fn files(&self, i: u32) -> u32 {
        self.files[i as usize]
    }
    pub fn mtime(&self, i: u32) -> i64 {
        self.mtime[i as usize]
    }
    pub fn flags(&self, i: u32) -> u16 {
        self.flags[i as usize]
    }
    pub fn is_dir(&self, i: u32) -> bool {
        self.flags[i as usize] & F_DIR != 0
    }

    /// Full path. The root's name is already a path (`C:\`, `\\nas\media`).
    pub fn path(&self, i: u32) -> String {
        let chain = self.ancestors(i);
        let mut s = String::new();
        for (k, &a) in chain.iter().enumerate() {
            if k > 0 && !s.ends_with('\\') {
                s.push('\\');
            }
            s.push_str(&self.name(a));
        }
        s
    }

    /// Root first, `i` last.
    pub fn ancestors(&self, i: u32) -> Vec<u32> {
        let mut v = vec![i];
        let mut c = i;
        while self.parent[c as usize] != NONE {
            c = self.parent[c as usize];
            v.push(c);
        }
        v.reverse();
        v
    }

    /// Resolves an absolute path inside this tree. Case-insensitive.
    pub fn find_path(&self, path: &str) -> Option<u32> {
        let root = self.name(0);
        let rest = strip_prefix_ci(path.trim_end_matches('\\'), root.trim_end_matches('\\'))?;
        // `D:\ProjectsOld` isn't inside `D:\Projects`.
        if !rest.is_empty() && !rest.starts_with('\\') {
            return None;
        }
        let mut cur = 0u32;
        for part in rest.split('\\').filter(|p| !p.is_empty()) {
            let want: Vec<u16> = part.encode_utf16().collect();
            cur = self.children(cur).find(|&c| eq_ci(self.name_wide(c), &want))?;
        }
        Some(cur)
    }

    /// Visits every node under `i` (including `i`), depth first. Skips deleted subtrees.
    pub fn walk(&self, i: u32, mut f: impl FnMut(u32)) {
        let mut stack = vec![i];
        while let Some(n) = stack.pop() {
            if self.flags[n as usize] & F_GONE != 0 {
                continue;
            }
            f(n);
            let r = self.children(n);
            stack.extend(r.rev());
        }
    }

    /// Live children of `i`, largest first by current size. Storage order is fixed at
    /// build time (ids are indexes), so after removals it can be stale; sort here instead.
    pub fn children_sorted(&self, i: u32) -> Vec<u32> {
        let mut v: Vec<u32> = self.children(i).filter(|&c| self.flags[c as usize] & F_GONE == 0).collect();
        // Stable, so equal sizes keep the build-time name order.
        v.sort_by(|&a, &b| (self.alloc[b as usize], self.size[b as usize]).cmp(&(self.alloc[a as usize], self.size[a as usize])));
        v
    }

    /// Bytes on disk under `i` (itself included) that belong to files with other hard-link
    /// names. Deleting `i` doesn't free them while those names remain.
    pub fn shared_alloc(&self, i: u32) -> u64 {
        if i as usize >= self.len() {
            return 0;
        }
        let (mut sum, mut stack) = (0u64, vec![i]);
        while let Some(n) = stack.pop() {
            let f = self.flags[n as usize];
            if f & F_GONE != 0 {
                continue;
            }
            if f & F_SHARED != 0 {
                sum = sum.saturating_add(self.alloc[n as usize]);
            }
            stack.extend(self.children(n));
        }
        sum
    }

    /// Marks `i` deleted and subtracts its totals from every ancestor. A no-op when `i`
    /// or an ancestor is already gone: those bytes were subtracted then. Bytes of hard-linked
    /// files stay counted in the ancestors, since the file's other names keep them on disk.
    pub fn remove(&mut self, i: u32) {
        if i == 0 || i as usize >= self.len() || self.is_gone(i) {
            return;
        }
        let shared = self.shared_alloc(i);
        let (s, a, f) = (self.size[i as usize], self.alloc[i as usize].saturating_sub(shared), self.files[i as usize]);
        let mut p = self.parent[i as usize];
        while p != NONE {
            let k = p as usize;
            self.size[k] = self.size[k].saturating_sub(s);
            self.alloc[k] = self.alloc[k].saturating_sub(a);
            self.files[k] = self.files[k].saturating_sub(f);
            p = self.parent[k];
        }
        self.flags[i as usize] |= F_GONE;
        self.size[i as usize] = 0;
        self.alloc[i as usize] = 0;
        self.files[i as usize] = 0;
    }

    /// Marks `alias` as a hard-link alias of `canonical` after hard-link deduplication:
    /// sets `F_SHARED` on `canonical`, sets `F_LINK_ALIAS` on `alias`, and subtracts `alias`'s
    /// bytes from its ancestors without marking it `F_GONE` or decrementing `files`.
    pub fn mark_link_alias(&mut self, canonical: u32, alias: u32) -> u64 {
        if canonical == 0 || alias == 0 || canonical == alias || canonical as usize >= self.len() || alias as usize >= self.len() {
            return 0;
        }
        if self.is_gone(canonical) || self.is_gone(alias) || self.is_dir(canonical) || self.is_dir(alias) {
            return 0;
        }
        if self.flags[alias as usize] & F_LINK_ALIAS != 0 {
            return 0;
        }
        let (s, a) = (self.size[alias as usize], self.alloc[alias as usize]);
        let mut p = self.parent[alias as usize];
        while p != NONE {
            let k = p as usize;
            self.size[k] = self.size[k].saturating_sub(s);
            self.alloc[k] = self.alloc[k].saturating_sub(a);
            p = self.parent[k];
        }
        self.flags[canonical as usize] |= F_SHARED;
        self.flags[alias as usize] = (self.flags[alias as usize] & !F_SHARED) | F_LINK_ALIAS;
        self.size[alias as usize] = 0;
        self.alloc[alias as usize] = 0;
        a
    }

    /// Updates a live node's allocated bytes (e.g., after WOF compression) and propagates the
    /// delta up its ancestor chain.
    pub fn update_alloc(&mut self, i: u32, new_alloc: u64, set_flag: u16, clear_flag: u16) {
        if i == 0 || i as usize >= self.len() || self.is_gone(i) {
            return;
        }
        let old = self.alloc[i as usize];
        self.alloc[i as usize] = new_alloc;
        self.flags[i as usize] = (self.flags[i as usize] & !clear_flag) | set_flag;
        if old == new_alloc {
            return;
        }
        let mut p = self.parent[i as usize];
        while p != NONE {
            let k = p as usize;
            if new_alloc > old {
                self.alloc[k] = self.alloc[k].saturating_add(new_alloc - old);
            } else {
                self.alloc[k] = self.alloc[k].saturating_sub(old - new_alloc);
            }
            p = self.parent[k];
        }
    }

    /// `i` or one of its ancestors was deleted.
    pub fn is_gone(&self, i: u32) -> bool {
        let mut c = i;
        loop {
            if self.flags[c as usize] & F_GONE != 0 {
                return true;
            }
            c = self.parent[c as usize];
            if c == NONE {
                return false;
            }
        }
    }

    /// Largest files under `i`, largest first.
    pub fn top_files(&self, i: u32, n: usize) -> Vec<u32> {
        let mut heap = std::collections::BinaryHeap::with_capacity(n + 1);
        self.walk(i, |c| {
            if !self.is_dir(c) {
                heap.push(std::cmp::Reverse((self.disk(c), c)));
                if heap.len() > n {
                    heap.pop();
                }
            }
        });
        let mut v: Vec<(u64, u32)> = heap.into_iter().map(|r| r.0).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.into_iter().map(|x| x.1).collect()
    }

    /// Name search, case-insensitive substring. Largest matches first. Deleted nodes
    /// and anything under a deleted folder are left out.
    pub fn search(&self, query: &str, limit: usize) -> Vec<u32> {
        use rayon::prelude::*;
        let q: Vec<u16> = query.to_lowercase().encode_utf16().collect();
        if q.is_empty() {
            return vec![];
        }
        let mut hits: Vec<u32> = (1..self.len() as u32)
            .into_par_iter()
            .filter(|&i| contains_ci(self.name_wide(i), &q) && !self.is_gone(i))
            .collect();
        hits.par_sort_unstable_by(|&a, &b| self.disk(b).cmp(&self.disk(a)));
        hits.truncate(limit);
        hits
    }

    pub(crate) fn columns(&self) -> Columns<'_> {
        Columns {
            names: &self.names,
            name_off: &self.name_off,
            name_len: &self.name_len,
            parent: &self.parent,
            first_child: &self.first_child,
            n_children: &self.n_children,
            size: &self.size,
            alloc: &self.alloc,
            files: &self.files,
            mtime: &self.mtime,
            flags: &self.flags,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_columns(
        meta: ScanMeta,
        names: Vec<u16>,
        name_off: Vec<u32>,
        name_len: Vec<u16>,
        parent: Vec<u32>,
        first_child: Vec<u32>,
        n_children: Vec<u32>,
        size: Vec<u64>,
        alloc: Vec<u64>,
        files: Vec<u32>,
        mtime: Vec<i64>,
        flags: Vec<u16>,
    ) -> anyhow::Result<Tree> {
        let n = size.len();
        anyhow::ensure!(n > 0, "empty snapshot");
        for len in [name_off.len(), name_len.len(), parent.len(), first_child.len(), n_children.len(), alloc.len(), files.len(), mtime.len(), flags.len()] {
            anyhow::ensure!(len == n, "snapshot columns disagree in length");
        }
        anyhow::ensure!(n < NONE as usize, "snapshot too large");
        // Structure, not just bounds: `from_raw` numbers nodes breadth first, so every
        // parent id is below its children's. That alone makes `ancestors`, `path` and
        // `remove` terminate. Each child range must also hold only nodes that name its
        // owner as parent, and the ranges must cover every non-root node exactly once
        // (they can't overlap, since a node has one parent, so counting suffices). Then
        // `walk` only ever steps to larger ids and terminates too.
        anyhow::ensure!(parent[0] == NONE, "bad root");
        let mut kids = 0u64;
        for i in 0..n {
            anyhow::ensure!((name_off[i] as usize + name_len[i] as usize) <= names.len(), "bad name range");
            anyhow::ensure!(first_child[i] as usize + n_children[i] as usize <= n, "bad child range");
            anyhow::ensure!(i == 0 || (parent[i] as usize) < i, "bad parent");
            // Count before scanning, so overlapping ranges can't make this quadratic.
            kids += n_children[i] as u64;
            anyhow::ensure!(kids < n as u64, "child ranges don't cover the tree");
            let range = first_child[i] as usize..first_child[i] as usize + n_children[i] as usize;
            anyhow::ensure!(parent[range].iter().all(|&p| p as usize == i), "child range disagrees with parent");
        }
        anyhow::ensure!(kids == n as u64 - 1, "child ranges don't cover the tree");
        Ok(Tree { meta, names, name_off, name_len, parent, first_child, n_children, size, alloc, files, mtime, flags, kinds: Default::default() })
    }
}

pub(crate) struct Columns<'a> {
    pub names: &'a [u16],
    pub name_off: &'a [u32],
    pub name_len: &'a [u16],
    pub parent: &'a [u32],
    pub first_child: &'a [u32],
    pub n_children: &'a [u32],
    pub size: &'a [u64],
    pub alloc: &'a [u64],
    pub files: &'a [u32],
    pub mtime: &'a [i64],
    pub flags: &'a [u16],
}

pub(crate) fn lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) {
        c + 32
    } else if c >= 0x80 {
        char::from_u32(c as u32)
            .and_then(|ch| ch.to_lowercase().next())
            .and_then(|l| u16::try_from(l as u32).ok())
            .unwrap_or(c)
    } else {
        c
    }
}

pub fn eq_ci(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| x == y || lower(x) == lower(y))
}

/// `q` must already be lowercase.
fn contains_ci(hay: &[u16], q: &[u16]) -> bool {
    if q.len() > hay.len() {
        return false;
    }
    hay.windows(q.len()).any(|w| w.iter().zip(q).all(|(&x, &y)| lower(x) == y))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// FILETIME (100 ns ticks since 1601) to Unix seconds.
pub fn filetime_to_unix(ft: i64) -> i64 {
    if ft <= 0 {
        0
    } else {
        (ft - 116_444_736_000_000_000) / 10_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn sample() -> Tree {
        let mut r = RawTree::default();
        let root = r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let users = r.push(root, &w("Users"), F_DIR, 0, 0, 10);
        let big = r.push(users, &w("big.iso"), 0, 5000, 8192, 100);
        let _small = r.push(users, &w("a.txt"), 0, 10, 4096, 50);
        let win = r.push(root, &w("Windows"), F_DIR, 0, 0, 0);
        r.push(win, &w("x.dll"), 0, 100, 4096, 20);
        // orphan whose parent is out of range
        r.push(999, &w("lost"), 0, 1, 1, 0);
        let _ = big;
        Tree::from_raw(r, ScanMeta::default())
    }

    #[test]
    fn totals_order_and_paths() {
        let t = sample();
        assert_eq!(t.len(), 6, "orphan dropped");
        assert_eq!(t.size(0), 5110);
        assert_eq!(t.alloc(0), 16384);
        assert_eq!(t.files(0), 3);
        let kids: Vec<String> = t.children(0).map(|c| t.name(c)).collect();
        assert_eq!(kids, ["Users", "Windows"]);
        let users = t.find_path("c:\\users").unwrap();
        assert_eq!(t.mtime(users), 100, "dir mtime is newest in subtree");
        let iso = t.find_path("C:\\Users\\BIG.ISO").unwrap();
        assert_eq!(t.path(iso), "C:\\Users\\big.iso");
        assert_eq!(t.top_files(0, 1), vec![iso]);
        assert_eq!(t.search("txt", 10).len(), 1);
    }

    #[test]
    fn remove_updates_ancestors() {
        let mut t = sample();
        let iso = t.find_path("C:\\Users\\big.iso").unwrap();
        t.remove(iso);
        assert_eq!(t.alloc(0), 8192);
        assert_eq!(t.files(0), 2);
        assert!(t.is_gone(iso));
        assert!(t.top_files(0, 5).iter().all(|&f| f != iso));
    }

    #[test]
    fn removing_a_hard_linked_file_keeps_its_bytes() {
        let mut t = sample();
        let users = t.find_path("C:\\Users").unwrap();
        let iso = t.find_path("C:\\Users\\big.iso").unwrap();
        let before = t.alloc(0);
        t.flags[iso as usize] |= F_SHARED;
        assert_eq!(t.shared_alloc(users), t.alloc(iso));
        t.remove(users);
        assert_eq!(t.alloc(0), before - 4096, "only a.txt's bytes go; the linked file is still on disk");
        assert_eq!(t.files(0), 1);
    }

    #[test]
    fn find_path_needs_a_separator_after_the_root() {
        let t = sample();
        assert!(t.find_path("C:\\Users").is_some());
        assert!(t.find_path("C:Users").is_none());
        let mut r = RawTree::default();
        r.push(NONE, &w("D:\\Projects"), F_DIR, 0, 0, 0);
        let sub = Tree::from_raw(r, ScanMeta::default());
        assert_eq!(sub.find_path("D:\\Projects"), Some(0));
        assert_eq!(sub.find_path("D:\\ProjectsOld"), None);
    }

    #[test]
    fn double_remove_subtracts_once() {
        let mut t = sample();
        let users = t.find_path("C:\\Users").unwrap();
        let iso = t.find_path("C:\\Users\\big.iso").unwrap();
        t.remove(users);
        let (a, f) = (t.alloc(0), t.files(0));
        assert_eq!(a, 4096, "only Windows\\x.dll left");
        t.remove(iso);
        t.remove(users);
        assert_eq!((t.alloc(0), t.files(0)), (a, f));
    }

    #[test]
    fn search_skips_removed() {
        let mut t = sample();
        assert_eq!(t.search("txt", 10).len(), 1);
        let users = t.find_path("C:\\Users").unwrap();
        t.remove(users);
        assert!(t.search("txt", 10).is_empty(), "a.txt is under a removed folder");
        assert!(t.search("users", 10).is_empty());
        assert_eq!(t.search("x.dll", 10).len(), 1);
    }

    #[test]
    fn children_sorted_after_remove() {
        let mut t = sample();
        let users = t.find_path("C:\\Users").unwrap();
        let win = t.find_path("C:\\Windows").unwrap();
        assert_eq!(t.children_sorted(0), vec![users, win]);
        let iso = t.find_path("C:\\Users\\big.iso").unwrap();
        let txt = t.find_path("C:\\Users\\a.txt").unwrap();
        t.remove(iso);
        // Both hold 4096 bytes now; Windows wins on logical size (100 vs 10).
        assert_eq!(t.children_sorted(0), vec![win, users], "re-sorted by current size");
        assert_eq!(t.children_sorted(users), vec![txt], "removed child left out");
    }

    /// Reloads `t` through `from_columns` with the structural columns replaced.
    fn rebuild(t: &Tree, parent: Vec<u32>, first_child: Vec<u32>, n_children: Vec<u32>) -> anyhow::Result<Tree> {
        let c = t.columns();
        Tree::from_columns(
            ScanMeta::default(),
            c.names.to_vec(),
            c.name_off.to_vec(),
            c.name_len.to_vec(),
            parent,
            first_child,
            n_children,
            c.size.to_vec(),
            c.alloc.to_vec(),
            c.files.to_vec(),
            c.mtime.to_vec(),
            c.flags.to_vec(),
        )
    }

    #[test]
    fn from_columns_rejects_bad_structure() {
        let t = sample();
        let c = t.columns();
        let (parent, first, kids) = (c.parent.to_vec(), c.first_child.to_vec(), c.n_children.to_vec());
        assert!(rebuild(&t, parent.clone(), first.clone(), kids.clone()).is_ok(), "untouched columns load");

        // Parent cycle between two nodes; every index is still in bounds.
        let mut p = parent.clone();
        p[1] = 3;
        p[3] = 1;
        assert!(rebuild(&t, p, first.clone(), kids.clone()).is_err(), "cycle");

        let mut p = parent.clone();
        p[0] = 1;
        assert!(rebuild(&t, p, first.clone(), kids.clone()).is_err(), "root has a parent");

        // Root's range claims a grandchild.
        let mut f = first.clone();
        f[0] = 2;
        assert!(rebuild(&t, parent.clone(), f, kids.clone()).is_err(), "range disagrees with parent[]");

        // Every node claims every other node: must fail fast, not scan n² entries.
        let n = t.len() as u32;
        assert!(rebuild(&t, parent.clone(), vec![1; n as usize], vec![n - 1; n as usize]).is_err(), "overlapping ranges");

        let mut k = kids.clone();
        k[0] = 0;
        assert!(rebuild(&t, parent, first, k).is_err(), "nodes outside every range");
    }

    #[test]
    fn cycles_do_not_hang() {
        let mut r = RawTree::default();
        r.push(NONE, &w("R"), F_DIR, 0, 0, 0);
        r.push(2, &w("a"), F_DIR, 0, 0, 0); // 1 -> 2
        r.push(1, &w("b"), F_DIR, 0, 0, 0); // 2 -> 1
        let t = Tree::from_raw(r, ScanMeta::default());
        assert_eq!(t.len(), 1);
    }
}
