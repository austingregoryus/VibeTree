//! How much of a Linux disk image could come back, worked out without starting WSL.
//!
//! WSL and Docker Desktop keep Linux files inside `ext4.vhdx` and `docker_data.vhdx`. Those
//! files grow and never shrink by themselves. This reads the two layers involved, strictly
//! read-only: the VHDX container (which 1 MB to 256 MB blocks of the virtual disk are stored in
//! the file, and where) and the ext4 filesystem inside it (which of its blocks hold data).
//!
//! Compaction works on whole VHDX blocks. A block goes only when nothing in it is in use, so the
//! answer is the file's size less its own bookkeeping and every stored block that still holds at
//! least one used piece of ext4. Free space scattered between files doesn't count. Anything
//! this can't read as ext4 (other partitions, gaps between them) counts as in use, so when in
//! doubt the figure is too low rather than too high. Giving the space back needs `fstrim` inside
//! Linux first, then a compaction.
//!
//! Layouts are from Microsoft's [MS-VHDX] and the kernel's ext4 documentation. Every field read
//! from the file is checked before it is used: a damaged file is an error, never a panic, a huge
//! allocation or an endless loop.

use std::fs::File;
use std::os::windows::fs::{FileExt, OpenOptionsExt};

use anyhow::{bail, ensure, Context, Result};
use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};

const KB: u64 = 1 << 10;
const MB: u64 = 1 << 20;
/// The format's own limit for a virtual disk: 64 TB.
const MAX_DISK: u64 = 64 << 40;
/// Twice the ext4 groups a 64 TB disk has with 4 KB blocks. Past this the walk isn't worth it.
const MAX_GROUPS: u64 = 1 << 20;

/// What a disk image holds, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct DiskUse {
    /// What the image takes on the Windows drive.
    pub file: u64,
    /// What Linux has in use inside it, as its `df` counts: without the filesystem's own inode
    /// tables, maps and journal. On a 1 TB disk those claim about 18 GB, nearly all of it never
    /// written, so counting them could show more in use than the whole file holds.
    pub used: u64,
    /// What compaction can give back after a trim.
    pub reclaimable: u64,
    /// Both figures come from the filesystem's own block maps, and nothing suggested those were
    /// out of date. When false, treat the figures as "about".
    pub exact: bool,
    /// The image wasn't closed cleanly: changes are still waiting in its log.
    pub dirty: bool,
}

/// Why an image couldn't be opened when WSL, Docker or Windows has it attached. Look for it with
/// `err.downcast_ref::<InUse>()` (or `err.is::<InUse>()`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InUse;

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the disk image is in use; stop WSL or quit Docker Desktop to measure it")
    }
}

impl std::error::Error for InUse {}

/// Measures the disk image at `path` (a `.vhdx` holding ext4). Reads a few dozen MB at most for
/// an ordinary disk. Never blocks whoever else wants the file, and never writes to it.
///
/// WSL and Docker Desktop let others read their images while they run. The figures then trail
/// what Linux did in the last moments, and `exact` is false. `dirty` isn't a sign of running:
/// it can be set on a stopped image and clear on one in use.
pub fn inspect(path: &str) -> Result<DiskUse> {
    let f = File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).open(path).map_err(|e| match e.raw_os_error().map(|c| c as u32) {
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) => anyhow::Error::new(InUse),
        _ => anyhow::Error::new(e).context("can't open the disk image"),
    })?;
    let len = f.metadata()?.len();
    let read = |mut off: u64, mut buf: &mut [u8]| -> Result<()> {
        while !buf.is_empty() {
            let n = match f.seek_read(buf, off) {
                Ok(0) => bail!("the disk image ends too soon"),
                Ok(n) => n,
                Err(e) if matches!(e.raw_os_error().map(|c| c as u32), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)) => return Err(InUse.into()),
                Err(e) => return Err(e).context("can't read the disk image"),
            };
            off += n as u64;
            buf = &mut buf[n..];
        }
        Ok(())
    };
    measure(&read, len, crate::cleanup::file_bytes(path))
}

type ReadAt<'a> = &'a dyn Fn(u64, &mut [u8]) -> Result<()>;

/// `len` is the file's length, `file` the space it takes on the drive (less when sparse).
fn measure(read: ReadAt, len: u64, file: u64) -> Result<DiskUse> {
    let mut d = Vhdx::open(read, len)?;
    let mut spare = Bits::new(d.blocks);
    let (mut used, mut exact) = (0u64, !d.dirty);
    let (parts, all_known) = ext4_parts(&mut d)?;
    exact &= all_known;
    let (mut walked, mut groups) = (true, 0u64);
    for (start, size) in parts {
        let fs = Ext4::open(&mut d, start, size)?;
        exact &= !fs.unclean;
        groups = groups.saturating_add(fs.groups);
        if fs.meta_bg || groups > MAX_GROUPS {
            used = used.saturating_add(fs.in_files(fs.used, 0));
            walked = false;
        } else {
            let (u, agrees) = fs.walk(&mut d, &mut spare)?;
            used = used.saturating_add(u);
            exact &= agrees;
        }
    }
    let kept = d.kept(&spare)?;
    let reclaimable = if d.fixed {
        0 // a fixed-size image is all there from the start, and compaction refuses it
    } else if walked {
        file.saturating_sub(d.overhead).saturating_sub(kept)
    } else {
        // Without the maps there is no telling how the used blocks are spread: the most it can be.
        file.saturating_sub(d.overhead).saturating_sub(used)
    };
    Ok(DiskUse { file, used, reclaimable, exact: exact && walked, dirty: d.dirty })
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    b.get(i..i + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u16_at(b, i) as u32 | (u16_at(b, i + 2) as u32) << 16
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    u32_at(b, i) as u64 | (u32_at(b, i + 4) as u64) << 32
}

/// CRC-32C (Castagnoli), as VHDX uses it.
fn crc32c(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0x82F6_3B78 } else { c >> 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !data.iter().fold(!0u32, |c, &b| TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

/// Whether a header or region table is intact: the right signature, and a CRC-32C at offset 4
/// computed with that field as zero.
fn sealed(b: &mut [u8], sig: &[u8; 4]) -> bool {
    let want = u32_at(b, 4);
    b[4..8].fill(0);
    let ok = &b[..4] == sig && crc32c(b) == want;
    b[4..8].copy_from_slice(&want.to_le_bytes());
    ok
}

/// One bit per block of the virtual disk.
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: u64) -> Bits {
        Bits(vec![0; n.div_ceil(64) as usize])
    }

    fn put(&mut self, i: u64, on: bool) {
        if let Some(w) = self.0.get_mut((i / 64) as usize) {
            let m = 1u64 << (i % 64);
            *w = if on { *w | m } else { *w & !m };
        }
    }

    fn get(&self, i: u64) -> bool {
        self.0.get((i / 64) as usize).is_some_and(|w| w >> (i % 64) & 1 != 0)
    }
}

// GUIDs as they lie in the file: the first three fields are little-endian.
const REGION_BAT: [u8; 16] = [0x66, 0x77, 0xC2, 0x2D, 0x23, 0xF6, 0x00, 0x42, 0x9D, 0x64, 0x11, 0x5E, 0x9B, 0xFD, 0x4A, 0x08];
const REGION_META: [u8; 16] = [0x06, 0xA2, 0x7C, 0x8B, 0x90, 0x47, 0x9A, 0x4B, 0xB8, 0xFE, 0x57, 0x5F, 0x05, 0x0F, 0x88, 0x6E];
const ITEM_PARAMS: [u8; 16] = [0x37, 0x67, 0xA1, 0xCA, 0x36, 0xFA, 0x43, 0x4D, 0xB3, 0xB6, 0x33, 0xF0, 0xAA, 0x44, 0xE7, 0x6B];
const ITEM_SIZE: [u8; 16] = [0x24, 0x42, 0xA5, 0x2F, 0x1B, 0xCD, 0x76, 0x48, 0xB2, 0x11, 0x5D, 0xBE, 0xD8, 0x3B, 0xF4, 0xB8];
const ITEM_SECTOR: [u8; 16] = [0x1D, 0xBF, 0x41, 0x81, 0x6F, 0xA9, 0x09, 0x47, 0xBA, 0x47, 0xF2, 0x33, 0xA8, 0xFA, 0xAB, 0x5F];

const HEADERS: [u64; 2] = [64 * KB, 128 * KB];
const REGION_TABLES: [u64; 2] = [192 * KB, 256 * KB];
const TABLE_LEN: usize = 64 << 10;

/// A block of the virtual disk that is stored in full. The other states (never written,
/// undefined, zero, trimmed) read as zeros here.
const PRESENT: u64 = 6;

/// The container: maps the virtual disk onto the file.
struct Vhdx<'a> {
    read: ReadAt<'a>,
    len: u64,
    size: u64,
    block: u64,
    blocks: u64,
    sector: u64,
    /// Payload blocks per sector-bitmap block. The block table has one extra entry after each run.
    ratio: u64,
    bat: u64,
    /// Bytes of the file that are bookkeeping: headers, log, metadata and the block table.
    overhead: u64,
    fixed: bool,
    dirty: bool,
    /// One piece of the block table, and which piece it is. Lookups mostly go upwards, so this
    /// saves nearly all the reads without ever holding the table whole.
    page: Vec<u8>,
    page_no: u64,
}

impl<'a> Vhdx<'a> {
    fn open(read: ReadAt<'a>, len: u64) -> Result<Vhdx<'a>> {
        ensure!(len >= MB, "not a VHDX disk image: too small");
        let mut id = [0u8; 8];
        read(0, &mut id)?;
        ensure!(&id == b"vhdxfile", "not a VHDX disk image");

        // Two headers are updated in turn; the intact one with the higher sequence number counts.
        let mut head: Option<Vec<u8>> = None;
        for off in HEADERS {
            let mut b = vec![0u8; 4096];
            read(off, &mut b)?;
            if sealed(&mut b, b"head") && head.as_ref().is_none_or(|h| u64_at(&b, 8) > u64_at(h, 8)) {
                head = Some(b);
            }
        }
        let head = head.context("the disk image's headers are damaged")?;
        ensure!(u16_at(&head, 66) == 1, "unsupported VHDX version {}", u16_at(&head, 66));
        let dirty = head[48..64].iter().any(|&b| b != 0);
        let log = u32_at(&head, 68) as u64;
        ensure!(log <= len, "the disk image's log is larger than the file");

        let mut table = vec![0u8; TABLE_LEN];
        let mut intact = false;
        for off in REGION_TABLES {
            read(off, &mut table)?;
            if sealed(&mut table, b"regi") {
                intact = true;
                break;
            }
        }
        ensure!(intact, "the disk image's region tables are damaged");
        let n = u32_at(&table, 8) as usize;
        ensure!(n <= 2047, "the disk image's region table is damaged");
        let (mut bat, mut meta) = (None, None);
        for e in table[16..].chunks_exact(32).take(n) {
            let (off, size) = (u64_at(e, 16), u32_at(e, 24) as u64);
            let slot = match &e[..16] {
                g if g == REGION_BAT => &mut bat,
                g if g == REGION_META => &mut meta,
                _ => {
                    ensure!(u32_at(e, 28) & 1 == 0, "the disk image needs a VHDX feature this doesn't know");
                    continue;
                }
            };
            ensure!(off >= MB && off.checked_add(size).is_some_and(|end| end <= len), "a region lies outside the disk image");
            ensure!(slot.replace((off, size)).is_none(), "the disk image lists a region twice");
        }
        let (bat, bat_len) = bat.context("the disk image has no block table")?;
        let (meta, meta_len) = meta.context("the disk image has no metadata")?;

        ensure!(meta_len >= TABLE_LEN as u64, "the disk image's metadata is too small");
        read(meta, &mut table)?;
        ensure!(&table[..8] == b"metadata", "the disk image's metadata is damaged");
        let n = u16_at(&table, 10) as usize;
        ensure!(n <= 2047, "the disk image's metadata is damaged");
        let item = |id: &[u8; 16], buf: &mut [u8]| -> Result<()> {
            let e = table[32..].chunks_exact(32).take(n).find(|e| &e[..16] == id).context("the disk image's metadata is incomplete")?;
            let (off, size) = (u32_at(e, 16) as u64, u32_at(e, 20) as u64);
            ensure!(off >= TABLE_LEN as u64 && size >= buf.len() as u64 && off + size <= meta_len, "the disk image's metadata is damaged");
            read(meta + off, buf)
        };
        let (mut params, mut size, mut sector) = ([0u8; 8], [0u8; 8], [0u8; 4]);
        item(&ITEM_PARAMS, &mut params)?;
        ensure!(u32_at(&params, 4) & 2 == 0, "this disk image holds only the changes to another one (a differencing disk)");
        item(&ITEM_SIZE, &mut size)?;
        item(&ITEM_SECTOR, &mut sector)?;
        let (block, size, sector) = (u32_at(&params, 0) as u64, u64_at(&size, 0), u32_at(&sector, 0) as u64);
        ensure!(block.is_power_of_two() && (MB..=256 * MB).contains(&block), "impossible block size {block}");
        ensure!(sector == 512 || sector == 4096, "impossible sector size {sector}");
        ensure!(size > 0 && size <= MAX_DISK && size.is_multiple_of(sector), "impossible disk size {size}");

        let ratio = (sector << 23) / block;
        let blocks = size.div_ceil(block);
        let entries = blocks + (blocks - 1) / ratio;
        ensure!(entries * 8 <= bat_len, "the disk image's block table is too short");
        let overhead = MB + log + meta_len + bat_len;
        Ok(Vhdx { read, len, size, block, blocks, sector, ratio, bat, overhead, fixed: u32_at(&params, 4) & 1 != 0, dirty, page: Vec::new(), page_no: 0 })
    }

    /// Where block `i` of the virtual disk is stored in the file; `None` when it reads as zeros.
    fn stored(&mut self, i: u64) -> Result<Option<u64>> {
        const PAGE: u64 = 64 * KB;
        ensure!(i < self.blocks, "read past the end of the virtual disk");
        let at = (i + i / self.ratio) * 8;
        if self.page.is_empty() || self.page_no != at / PAGE {
            // The whole block table was checked to lie inside the file, but not that it fills
            // its last page.
            let off = self.bat + at / PAGE * PAGE;
            let mut page = std::mem::take(&mut self.page);
            page.resize(PAGE.min(self.len - off) as usize, 0);
            (self.read)(off, &mut page)?;
            (self.page, self.page_no) = (page, at / PAGE);
        }
        let e = u64_at(&self.page, (at % PAGE) as usize);
        match e & 7 {
            0..=3 => Ok(None),
            PRESENT => {
                let off = (e >> 20) * MB;
                // An image in use can grow after its length was read.
                ensure!(off >= MB && off.checked_add(self.block).is_some_and(|end| end <= self.len || self.dirty), "a stored block lies outside the disk image");
                Ok(Some(off))
            }
            s => bail!("the block table holds an impossible state ({s})"),
        }
    }

    /// Reads the virtual disk, as the machine using it would see it.
    fn read_disk(&mut self, mut off: u64, mut buf: &mut [u8]) -> Result<()> {
        ensure!(off.checked_add(buf.len() as u64).is_some_and(|end| end <= self.size), "read past the end of the virtual disk");
        while !buf.is_empty() {
            let within = off % self.block;
            let n = (self.block - within).min(buf.len() as u64) as usize;
            let (now, rest) = buf.split_at_mut(n);
            match self.stored(off / self.block)? {
                Some(at) => (self.read)(at + within, now)?,
                None => now.fill(0),
            }
            off += n as u64;
            buf = rest;
        }
        Ok(())
    }

    /// Bytes of stored blocks that have to stay: everything but those marked spare.
    fn kept(&mut self, spare: &Bits) -> Result<u64> {
        let mut n = 0;
        for i in 0..self.blocks {
            if self.stored(i)?.is_some() && !spare.get(i) {
                n += 1;
            }
        }
        Ok(n * self.block)
    }
}

fn has_ext4(d: &mut Vhdx, start: u64) -> Result<bool> {
    let mut magic = [0u8; 2];
    let at = start.saturating_add(1024 + 0x38);
    if at.saturating_add(2) > d.size {
        return Ok(false);
    }
    d.read_disk(at, &mut magic)?;
    Ok(magic == [0x53, 0xEF])
}

/// The ext4 filesystems on the disk as (start, size) in bytes, and whether they are all there is.
/// WSL formats the whole disk without partitions; others may use a GPT or MBR table.
fn ext4_parts(d: &mut Vhdx) -> Result<(Vec<(u64, u64)>, bool)> {
    if has_ext4(d, 0)? {
        return Ok((vec![(0, d.size)], true));
    }
    let sector = d.sector;
    let mut parts: Vec<(u64, u64)> = Vec::new();
    // Both in sectors. A nonsense entry becomes one that can't fit, and is refused below.
    let bytes = |start: u64, count: u64| (start.saturating_mul(sector), count.saturating_mul(sector));
    let mut b = [0u8; 512];
    if d.size >= 2 * sector + 512 {
        d.read_disk(sector, &mut b)?;
    }
    if &b[..8] == b"EFI PART" {
        let (at, n, each) = (u64_at(&b, 72).saturating_mul(sector), u32_at(&b, 80) as usize, u32_at(&b, 84) as usize);
        ensure!(n <= 1024 && (128..=4096).contains(&each), "the partition table is damaged");
        let mut t = vec![0u8; n * each];
        d.read_disk(at, &mut t)?;
        for e in t.chunks_exact(each).filter(|e| e[..16].iter().any(|&x| x != 0)) {
            let (first, last) = (u64_at(e, 32), u64_at(e, 40));
            ensure!(first > 0 && last >= first, "the partition table is damaged");
            parts.push(bytes(first, (last - first).saturating_add(1)));
        }
    } else {
        ensure!(d.size >= 512, "no ext4 filesystem found in the disk image");
        d.read_disk(0, &mut b)?;
        if b[510..] == [0x55, 0xAA] {
            for e in b[446..510].chunks_exact(16).filter(|e| e[4] != 0) {
                parts.push(bytes(u32_at(e, 8) as u64, u32_at(e, 12) as u64));
            }
        }
    }
    parts.sort_unstable();
    let mut end = sector;
    for &(start, size) in &parts {
        ensure!(start >= end && start.checked_add(size).is_some_and(|e| e <= d.size), "the partition table is damaged");
        end = start + size;
    }
    let all = parts.len();
    let mut found = Vec::new();
    for p in parts {
        if has_ext4(d, p.0)? {
            found.push(p);
        }
    }
    ensure!(!found.is_empty(), "no ext4 filesystem found in the disk image");
    let known = found.len() == all;
    Ok((found, known))
}

/// An ext4 filesystem's layout, from its superblock.
struct Ext4 {
    /// Where it starts on the virtual disk.
    start: u64,
    block: u64,
    /// Space is handed out in clusters: one block, unless the filesystem was made with `bigalloc`.
    cluster: u64,
    blocks: u64,
    first: u64,
    clusters_per_group: u64,
    groups: u64,
    desc: usize,
    inode_table: u64,
    /// Blocks at the start of a group that holds a spare superblock.
    spare_head: u64,
    /// Blocks in use by the superblock's own count. Linux brings it up to date only now and then
    /// while the disk is mounted.
    used: u64,
    /// Blocks the journal takes.
    journal: u64,
    sparse_super: bool,
    sparse_super2: Option<[u64; 2]>,
    lazy_maps: bool,
    meta_bg: bool,
    /// It wasn't unmounted cleanly, so the newest changes may still be in its journal.
    unclean: bool,
}

const COMPAT_SPARSE_SUPER2: u32 = 0x200;
const INCOMPAT_RECOVER: u32 = 0x4;
const INCOMPAT_JOURNAL_DEV: u32 = 0x8;
const INCOMPAT_META_BG: u32 = 0x10;
const INCOMPAT_64BIT: u32 = 0x80;
const RO_SPARSE_SUPER: u32 = 0x1;
const RO_GDT_CSUM: u32 = 0x10;
const RO_BIGALLOC: u32 = 0x200;
const RO_METADATA_CSUM: u32 = 0x400;
/// Group flag: the block map was never written; the group holds nothing but its own bookkeeping.
const BLOCK_UNINIT: u16 = 2;

impl Ext4 {
    fn open(d: &mut Vhdx, start: u64, size: u64) -> Result<Ext4> {
        let mut s = [0u8; 1024];
        d.read_disk(start + 1024, &mut s)?;
        ensure!(u16_at(&s, 0x38) == 0xEF53, "no ext4 filesystem found in the disk image");
        let (compat, incompat, ro) = (u32_at(&s, 0x5C), u32_at(&s, 0x60), u32_at(&s, 0x64));
        ensure!(incompat & INCOMPAT_JOURNAL_DEV == 0, "this ext4 disk holds only another one's journal");
        let wide = incompat & INCOMPAT_64BIT != 0;
        let count = |lo: usize, hi: usize| u32_at(&s, lo) as u64 | if wide { (u32_at(&s, hi) as u64) << 32 } else { 0 };
        let (blocks, free) = (count(0x4, 0x150), count(0xC, 0x158));
        let (log_block, log_cluster) = (u32_at(&s, 0x18), u32_at(&s, 0x1C));
        ensure!(log_block <= 6, "impossible ext4 block size");
        let block = 1024u64 << log_block;
        ensure!(blocks > 0 && blocks.checked_mul(block).is_some_and(|b| b <= size), "the ext4 filesystem is larger than its disk");
        // Unlike the counts per group, the superblock's free count is in blocks even with bigalloc.
        ensure!(free <= blocks, "the ext4 superblock is damaged");
        let first = u32_at(&s, 0x14) as u64;
        ensure!(first <= 1 && first < blocks, "the ext4 superblock is damaged");

        let per_group = u32_at(&s, 0x20) as u64;
        let (cluster, clusters_per_group) = if ro & RO_BIGALLOC != 0 {
            ensure!(log_cluster >= log_block && log_cluster - log_block <= 16, "impossible ext4 cluster size");
            let ratio = 1u64 << (log_cluster - log_block);
            let n = u32_at(&s, 0x24) as u64;
            ensure!(n * ratio == per_group, "the ext4 superblock is damaged");
            (block * ratio, n)
        } else {
            (block, per_group)
        };
        // One block of map per group limits its size.
        ensure!(clusters_per_group >= 8 && clusters_per_group.is_multiple_of(8) && clusters_per_group <= block * 8, "impossible ext4 group size");
        let groups = (blocks - first).div_ceil(per_group);

        let desc = if wide { u16_at(&s, 0xFE) as usize } else { 32 };
        ensure!(desc.is_power_of_two() && (32..=1024).contains(&desc) && (!wide || desc >= 64), "impossible ext4 descriptor size");
        let inode = if u32_at(&s, 0x4C) == 0 { 128 } else { u16_at(&s, 0x58) as u64 };
        let inode_table = (u32_at(&s, 0x28) as u64 * inode).div_ceil(block);
        // Keeps the walk bounded: together the inode tables can't outgrow the filesystem.
        ensure!(groups.checked_mul(inode_table).is_some_and(|n| n <= blocks), "the ext4 superblock is damaged");
        let table_blocks = (groups * desc as u64).div_ceil(block);
        ensure!((first + 1).saturating_add(table_blocks) <= blocks, "the ext4 superblock is damaged");
        Ok(Ext4 {
            start,
            block,
            cluster,
            blocks,
            first,
            clusters_per_group,
            groups,
            desc,
            inode_table,
            spare_head: 1 + table_blocks + u16_at(&s, 0xCE) as u64,
            used: blocks - free,
            // The superblock keeps a copy of the journal's inode, its size included.
            journal: if s[0xFD] == 1 { ((u32_at(&s, 0x148) as u64) << 32 | u32_at(&s, 0x14C) as u64) / block } else { 0 },
            sparse_super: ro & RO_SPARSE_SUPER != 0,
            sparse_super2: (compat & COMPAT_SPARSE_SUPER2 != 0).then(|| [u32_at(&s, 0x24C) as u64, u32_at(&s, 0x250) as u64]),
            lazy_maps: ro & (RO_GDT_CSUM | RO_METADATA_CSUM) != 0,
            meta_bg: incompat & INCOMPAT_META_BG != 0,
            unclean: incompat & INCOMPAT_RECOVER != 0,
        })
    }

    /// What `df` calls used, in bytes: `taken` blocks less the filesystem's own, `heads` of them
    /// being copies of the superblock and group descriptors.
    fn in_files(&self, taken: u64, heads: u64) -> u64 {
        let own = (2 + self.inode_table).saturating_mul(self.groups).saturating_add(heads).saturating_add(self.journal).saturating_add(self.first);
        taken.saturating_sub(own) * self.block
    }

    /// Whether group `g` starts with a spare copy of the superblock and group descriptors.
    fn has_super(&self, g: u64) -> bool {
        let power = |of: u64| {
            let mut n = of;
            while n < g {
                n *= of;
            }
            n == g
        };
        match self.sparse_super2 {
            Some(two) => g == 0 || two.contains(&g),
            None => !self.sparse_super || g <= 1 || power(3) || power(5) || power(7),
        }
    }

    /// Reads every group's block map. Returns the bytes files use and whether the maps agree with
    /// the group descriptors, and marks in `spare` each block of the virtual disk that lies
    /// wholly inside this filesystem with nothing in use.
    fn walk(&self, d: &mut Vhdx, spare: &mut Bits) -> Result<(u64, bool)> {
        let unit = d.block;
        for i in self.start.div_ceil(unit)..(self.start + self.blocks * self.block) / unit {
            spare.put(i, true);
        }
        // `at` and `n` in ext4 blocks, already checked to lie inside the filesystem.
        let mut busy = |at: u64, n: u64| {
            if n > 0 {
                let from = self.start + at * self.block;
                for i in from / unit..=(from + n * self.block - 1) / unit {
                    spare.put(i, false);
                }
            }
        };
        busy(0, self.first + 1);

        let clusters = (self.blocks - self.first).div_ceil(self.cluster / self.block);
        let (mut used, mut heads, mut agrees) = (0u64, 0u64, true);
        let mut table = vec![0u8; TABLE_LEN];
        let mut map = vec![0u8; (self.clusters_per_group / 8) as usize];
        let per_read = (TABLE_LEN / self.desc) as u64;
        for g in 0..self.groups {
            if g % per_read == 0 {
                let n = (self.groups - g).min(per_read) as usize * self.desc;
                d.read_disk(self.start + (self.first + 1) * self.block + g * self.desc as u64, &mut table[..n])?;
            }
            let e = &table[(g % per_read) as usize * self.desc..][..self.desc];
            let wide = |lo: usize, hi: usize| u32_at(e, lo) as u64 | if self.desc >= 64 { (u32_at(e, hi) as u64) << 32 } else { 0 };
            let (block_map, inode_map, inodes) = (wide(0x0, 0x20), wide(0x4, 0x24), wide(0x8, 0x28));
            for (at, n) in [(block_map, 1), (inode_map, 1), (inodes, self.inode_table)] {
                ensure!(at >= self.first && at.checked_add(n).is_some_and(|end| end <= self.blocks), "an ext4 group points outside the filesystem");
                busy(at, n);
            }
            let here = self.clusters_per_group.min(clusters - g * self.clusters_per_group);
            let free = u16_at(e, 0xC) as u64 | if self.desc >= 64 { (u16_at(e, 0x2C) as u64) << 16 } else { 0 };
            agrees &= free <= here;
            let base = self.first + g * self.clusters_per_group * (self.cluster / self.block);
            // Clips the last cluster to the end of the filesystem.
            let mut taken = |from: u64, to: u64| {
                let r = self.cluster / self.block;
                let (a, b) = (base + from * r, (base + to * r).min(self.blocks));
                busy(a, b.saturating_sub(a));
            };
            let head = self.has_super(g);
            heads += if head { self.spare_head } else { 0 };
            if self.lazy_maps && u16_at(e, 0x12) & BLOCK_UNINIT != 0 {
                if head {
                    taken(0, self.spare_head.div_ceil(self.cluster / self.block).min(here));
                }
                used += here.saturating_sub(free);
                continue;
            }
            d.read_disk(self.start + block_map * self.block, &mut map)?;
            let (mut at, mut n) = (0, 0);
            loop {
                let from = next_bit(&map, at, here, true);
                if from == here {
                    break;
                }
                at = next_bit(&map, from, here, false);
                taken(from, at);
                n += at - from;
            }
            used += n;
            agrees &= n + free == here;
        }
        let taken = (used * (self.cluster / self.block) + self.first).min(self.blocks);
        Ok((self.in_files(taken, heads), agrees))
    }
}

/// The first bit from `at` that is `set`, or `end`. Whole bytes of the other kind are skipped.
fn next_bit(map: &[u8], mut at: u64, end: u64, set: bool) -> u64 {
    let skip = if set { 0x00 } else { 0xFF };
    while at < end {
        let b = map[(at / 8) as usize];
        if b == skip {
            at = (at / 8 + 1) * 8;
        } else if (b >> (at % 8) & 1 != 0) == set {
            return at;
        } else {
            at += 1;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    #[ignore = "reads this PC's own WSL and Docker disks"]
    fn real_disks() {
        for v in crate::cleanup::virtual_disks() {
            let t = std::time::Instant::now();
            println!("{}: length {}, {:?}, {:?}", v.label, std::fs::metadata(&v.path).unwrap().len(), inspect(&v.path), t.elapsed());
        }
    }

    fn put(b: &mut [u8], at: usize, bytes: &[u8]) {
        b[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn seal(b: &mut [u8]) {
        b[4..8].fill(0);
        let c = crc32c(b);
        put(b, 4, &c.to_le_bytes());
    }

    /// A small VHDX writer: 1 MB each of headers, log, block table and metadata, then the blocks
    /// that were written to, 1 MB each unless told otherwise.
    #[derive(Clone)]
    struct Img {
        size: u64,
        block: u64,
        params: u32,
        log: u8,
        data: BTreeMap<u64, Vec<u8>>,
        /// Block table states other than "present", for blocks that still have their place in the file.
        states: BTreeMap<u64, u64>,
    }

    const BAT: usize = 2 << 20;
    const META: usize = 3 << 20;
    const ITEMS: usize = META + TABLE_LEN;

    impl Img {
        fn new(size: u64) -> Img {
            Img { size, block: MB, params: 0, log: 0, data: BTreeMap::new(), states: BTreeMap::new() }
        }

        fn write(&mut self, off: u64, mut bytes: &[u8]) {
            let mut off = off;
            while !bytes.is_empty() {
                let within = (off % self.block) as usize;
                let n = bytes.len().min(self.block as usize - within);
                let b = self.data.entry(off / self.block).or_insert_with(|| vec![0; self.block as usize]);
                put(b, within, &bytes[..n]);
                (off, bytes) = (off + n as u64, &bytes[n..]);
            }
        }

        fn build(&self) -> Vec<u8> {
            let mut f = vec![0u8; 4 << 20];
            put(&mut f, 0, b"vhdxfile");
            for (k, at) in HEADERS.into_iter().enumerate() {
                let h = &mut f[at as usize..][..4096];
                put(h, 0, b"head");
                put(h, 8, &(k as u64 + 7).to_le_bytes());
                h[48] = self.log;
                put(h, 66, &1u16.to_le_bytes());
                put(h, 68, &(MB as u32).to_le_bytes());
                put(h, 72, &MB.to_le_bytes());
                seal(h);
            }
            for at in REGION_TABLES {
                let r = &mut f[at as usize..][..TABLE_LEN];
                put(r, 0, b"regi");
                put(r, 8, &2u32.to_le_bytes());
                for (k, (id, off)) in [(REGION_BAT, BAT), (REGION_META, META)].into_iter().enumerate() {
                    let e = &mut r[16 + 32 * k..][..32];
                    put(e, 0, &id);
                    put(e, 16, &(off as u64).to_le_bytes());
                    put(e, 24, &(MB as u32).to_le_bytes());
                    put(e, 28, &1u32.to_le_bytes());
                }
                seal(r);
            }
            put(&mut f, META, b"metadata");
            put(&mut f, META + 10, &3u16.to_le_bytes());
            let mut params = (self.block as u32).to_le_bytes().to_vec();
            params.extend(self.params.to_le_bytes());
            for (k, (id, v)) in [(ITEM_PARAMS, params), (ITEM_SIZE, self.size.to_le_bytes().to_vec()), (ITEM_SECTOR, 512u32.to_le_bytes().to_vec())].into_iter().enumerate() {
                let e = META + 32 + 32 * k;
                put(&mut f, e, &id);
                put(&mut f, e + 16, &((TABLE_LEN + 16 * k) as u32).to_le_bytes());
                put(&mut f, e + 20, &(v.len() as u32).to_le_bytes());
                put(&mut f, ITEMS + 16 * k, &v);
            }
            let ratio = (512 << 23) / self.block;
            for (&i, b) in &self.data {
                let e = (f.len() as u64 / MB) << 20 | self.states.get(&i).copied().unwrap_or(PRESENT);
                put(&mut f, BAT + (i + i / ratio) as usize * 8, &e.to_le_bytes());
                f.extend_from_slice(b);
            }
            f
        }
    }

    /// Writes an ext4 filesystem's bookkeeping. All maps and inode tables sit in the first 1,000
    /// blocks of group 0, as `flex_bg` does it.
    #[derive(Clone)]
    struct Fs {
        start: u64,
        block: u64,
        blocks: u64,
        /// Blocks per cluster; more than one turns `bigalloc` on.
        ratio: u64,
        /// Groups whose block map was never written.
        uninit: Vec<u64>,
        /// (first block, count) of what files use.
        used: Vec<(u64, u64)>,
        /// Puts one group's block map somewhere else: (group, block).
        far_map: Option<(u64, u64)>,
        incompat: u32,
    }

    impl Fs {
        fn new(blocks: u64) -> Fs {
            Fs { start: 0, block: 4096, blocks, ratio: 1, uninit: vec![], used: vec![], far_map: None, incompat: INCOMPAT_64BIT }
        }

        /// Of the 1,000 blocks, 6 per group are bookkeeping, and so are the 2 blocks each spare
        /// superblock takes.
        fn write(&self, img: &mut Img) {
            let first = (self.block == 1024) as u64;
            let per_group = self.block * 8;
            let clusters = (self.blocks - first).div_ceil(self.ratio);
            let groups = clusters.div_ceil(per_group);
            assert!(groups <= 60);
            let mut all = vec![false; (groups * per_group) as usize];
            all[..(1000 / self.ratio) as usize].fill(true);
            for g in [1, 3, 5, 7, 9, 25, 27, 49].into_iter().filter(|&g| g < groups) {
                all[(g * per_group) as usize..][..2u64.div_ceil(self.ratio) as usize].fill(true);
            }
            for &(at, n) in &self.used {
                all[((at - first) / self.ratio) as usize..(at - first + n).div_ceil(self.ratio) as usize].fill(true);
            }
            let mut total = 0;
            for g in 0..groups {
                let here = per_group.min(clusters - g * per_group) as usize;
                let bits = &all[(g * per_group) as usize..][..per_group as usize];
                let lazy = self.uninit.contains(&g);
                let n = if lazy { 2u64.div_ceil(self.ratio) } else { bits[..here].iter().filter(|&&b| b).count() as u64 };
                total += n;
                let map_at = self.far_map.filter(|f| f.0 == g).map_or(100 + g, |f| f.1);
                let mut d = [0u8; 64];
                put(&mut d, 0, &(map_at as u32).to_le_bytes());
                put(&mut d, 4, &(200 + g as u32).to_le_bytes());
                put(&mut d, 8, &(300 + g as u32 * 4).to_le_bytes());
                put(&mut d, 0xC, &(here as u16 - n as u16).to_le_bytes());
                put(&mut d, 0x12, &(if lazy { BLOCK_UNINIT } else { 0 }).to_le_bytes());
                img.write(self.start + (first + 1) * self.block + g * 64, &d);
                if !lazy {
                    let mut map = vec![0u8; self.block as usize];
                    for (i, &b) in bits.iter().enumerate() {
                        // Past the end of the filesystem the map is padded with ones.
                        map[i / 8] |= ((b || i >= here) as u8) << (i % 8);
                    }
                    img.write(self.start + map_at * self.block, &map);
                }
            }
            let mut s = [0u8; 1024];
            let log = self.block.trailing_zeros() - 10;
            for (at, v) in [
                (0x4, self.blocks as u32),
                (0xC, (self.blocks - total * self.ratio) as u32),
                (0x14, first as u32),
                (0x18, log),
                (0x1C, log + self.ratio.trailing_zeros()),
                (0x20, (per_group * self.ratio) as u32),
                (0x24, per_group as u32),
                (0x28, (self.block / 64) as u32), // 256 bytes each: 4 blocks
                (0x4C, 1),
                (0x60, self.incompat),
                (0x64, RO_SPARSE_SUPER | RO_METADATA_CSUM | if self.ratio > 1 { RO_BIGALLOC } else { 0 }),
            ] {
                put(&mut s, at, &v.to_le_bytes());
            }
            put(&mut s, 0x38, &[0x53, 0xEF]);
            put(&mut s, 0x58, &256u16.to_le_bytes());
            put(&mut s, 0xFE, &64u16.to_le_bytes());
            img.write(self.start + 1024, &s);
        }
    }

    fn run(f: &[u8]) -> Result<DiskUse> {
        let read = |off: u64, buf: &mut [u8]| -> Result<()> {
            let from = usize::try_from(off)?;
            buf.copy_from_slice(from.checked_add(buf.len()).and_then(|to| f.get(from..to)).context("the disk image ends too soon")?);
            Ok(())
        };
        measure(&read, f.len() as u64, f.len() as u64)
    }

    /// 512 MB, 4 groups, the last one never written to. Of 7 stored blocks 3 are free in ext4.
    fn sample() -> (Img, Fs) {
        let mut img = Img::new(512 * MB);
        let fs = Fs { uninit: vec![3], used: vec![(40_000, 10)], ..Fs::new(131_072) };
        fs.write(&mut img); // stores block 0
        for i in [1, 156, 200, 300, 384, 385] {
            img.write(i * MB + 5, b"x"); // 1 is bookkeeping; 156 holds ext4 block 40,000; 384 holds a spare superblock
        }
        assert_eq!(img.data.len(), 7);
        (img, fs)
    }

    #[test]
    fn checksum_is_crc32c() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn counts_stored_blocks_that_ext4_does_not_use() {
        let (mut img, _) = sample();
        let want = DiskUse { file: 11 * MB, used: (1000 + 10 - 4 * 6 - 2) * 4096, reclaimable: 3 * MB, exact: true, dirty: false };
        assert_eq!(run(&img.build()).unwrap(), want);
        // A trimmed block keeps its place in the file until compaction.
        img.states.insert(200, 3);
        assert_eq!(run(&img.build()).unwrap(), want);
        // Where files share a block with free space, the block stays.
        let (mut img, mut fs) = sample();
        fs.used.push((200 * 256 + 255, 2));
        fs.write(&mut img);
        assert_eq!(run(&img.build()).unwrap().reclaimable, 2 * MB);
    }

    #[test]
    fn leaves_the_journal_out_of_what_is_used() {
        let (mut img, _) = sample();
        let before = run(&img.build()).unwrap().used;
        img.write(1024 + 0xFD, &[1]);
        img.write(1024 + 0x14C, &(300 * 4096u32).to_le_bytes());
        assert_eq!(run(&img.build()).unwrap().used, before - 300 * 4096);
    }

    #[test]
    fn a_fixed_size_image_gives_nothing_back() {
        let (mut img, _) = sample();
        img.params = 1;
        assert_eq!(run(&img.build()).unwrap().reclaimable, 0);
    }

    #[test]
    fn finds_blocks_past_the_sector_bitmap_entries() {
        // Every 4,096 blocks of 1 MB the block table has an entry that isn't a payload block.
        let mut img = Img::new(6 << 30);
        let far = (5 << 30) / 4096 + 5;
        let fs = Fs { far_map: Some((47, far)), used: vec![(far, 1), (47 * 32_768 + 700, 3)], ..Fs::new((6 << 30) / 4096) };
        fs.write(&mut img);
        img.write(4095 * MB, b"free");
        img.write(4096 * MB, b"free");
        img.write((47 * 128 + 2) * MB, b"used");
        let u = run(&img.build()).unwrap();
        assert_eq!((u.used, u.reclaimable, u.exact), ((1000 + 1 + 3 - 48 * 6 - 2) * 4096, 2 * MB, true));
    }

    #[test]
    fn reads_other_ext4_shapes() {
        // 1 KB blocks: the first group starts at block 1.
        let mut img = Img::new(64 * MB);
        let fs = Fs { block: 1024, used: vec![(20 * 1024 + 9, 1)], ..Fs::new(65_536) };
        fs.write(&mut img);
        img.write(20 * MB, b"used");
        img.write(21 * MB, b"free");
        let u = run(&img.build()).unwrap();
        assert_eq!((u.used, u.reclaimable, u.exact), ((1000 + 1 - 8 * 6 - 2) * 1024, MB, true));
        // Clusters of 64 KB.
        let mut img = Img::new(512 * MB);
        let fs = Fs { ratio: 16, used: vec![(256 * 9 + 30, 4)], ..Fs::new(131_072) };
        fs.write(&mut img);
        img.write(9 * MB, b"used");
        img.write(10 * MB, b"free");
        let u = run(&img.build()).unwrap();
        assert_eq!((u.used, u.reclaimable, u.exact), ((62 + 2) * 65_536 - (6 + 2) * 4096, MB, true));
    }

    #[test]
    fn finds_ext4_in_a_partition() {
        let (first, count) = (2048u64, 256 * 2048u64);
        let fs = Fs { start: first * 512, ..Fs::new(65_536) };
        let mut plain = Img::new(300 * MB);
        fs.write(&mut plain);
        plain.write(100 * MB, b"free");
        plain.write(290 * MB, b"after the partition, so it stays");
        let expect = |img: &Img, exact: bool| {
            let u = run(&img.build()).unwrap();
            assert_eq!((u.used, u.reclaimable, u.exact), ((1000 - 2 * 6 - 2) * 4096, MB, exact));
        };

        let mut mbr = plain.clone();
        mbr.write(510, &[0x55, 0xAA]);
        mbr.write(446 + 4, &[0x83]);
        mbr.write(446 + 8, &(first as u32).to_le_bytes());
        mbr.write(446 + 12, &(count as u32).to_le_bytes());
        expect(&mbr, true);

        let mut gpt = plain.clone();
        gpt.write(512, b"EFI PART");
        gpt.write(512 + 72, &2u64.to_le_bytes());
        gpt.write(512 + 80, &128u32.to_le_bytes());
        gpt.write(512 + 84, &128u32.to_le_bytes());
        let mut entry = |k: u64, first: u64, last: u64| {
            gpt.write(1024 + k * 128, &[1; 32]);
            gpt.write(1024 + k * 128 + 32, &first.to_le_bytes());
            gpt.write(1024 + k * 128 + 40, &last.to_le_bytes());
        };
        entry(0, first, first + count - 1);
        // A second partition that isn't ext4: how much of it is in use can't be told.
        entry(3, 280 * 2048, 299 * 2048);
        expect(&gpt, false);
        // Overlapping partitions make no sense.
        gpt.write(1024 + 3 * 128 + 32, &(first + 8).to_le_bytes());
        assert!(run(&gpt.build()).is_err());

        assert!(run(&Img::new(64 * MB).build()).unwrap_err().to_string().contains("no ext4"));
    }

    #[test]
    fn says_when_the_figures_are_rough() {
        let (mut img, mut fs) = sample();
        img.log = 9;
        let u = run(&img.build()).unwrap();
        assert_eq!((u.exact, u.dirty, u.reclaimable), (false, true, 3 * MB));

        let (mut img, _) = sample();
        fs.incompat |= INCOMPAT_RECOVER;
        fs.write(&mut img);
        let u = run(&img.build()).unwrap();
        assert_eq!((u.exact, u.dirty, u.reclaimable), (false, false, 3 * MB));

        // Without readable maps, only the superblock's count is left.
        fs.incompat |= INCOMPAT_META_BG;
        fs.write(&mut img);
        let u = run(&img.build()).unwrap();
        assert_eq!((u.exact, u.used, u.reclaimable), (false, (1014 - 24) * 4096, 7 * MB - (1014 - 24) * 4096));

        // A descriptor that disagrees with its map.
        let (mut img, _) = sample();
        img.write(4096 + 64 + 0xC, &5u16.to_le_bytes());
        assert!(!run(&img.build()).unwrap().exact);
    }

    #[test]
    fn uses_whichever_copy_is_intact() {
        let good = sample().0.build();
        let want = run(&good).unwrap();
        for (a, b) in [(HEADERS[0], HEADERS[1]), (REGION_TABLES[0], REGION_TABLES[1])] {
            let mut f = good.clone();
            f[a as usize + 100] ^= 1;
            assert_eq!(run(&f).unwrap(), want);
            f[b as usize + 100] ^= 1;
            assert!(run(&f).unwrap_err().to_string().contains("damaged"));
        }
        // The newer header decides whether the log is empty.
        let mut f = good;
        let h = &mut f[HEADERS[0] as usize..][..4096];
        h[50] = 1;
        seal(h);
        assert!(!run(&f).unwrap().dirty);
        let h = &mut f[HEADERS[0] as usize..][..4096];
        put(h, 8, &99u64.to_le_bytes());
        seal(h);
        assert!(run(&f).unwrap().dirty);
    }

    #[test]
    fn refuses_a_differencing_disk_and_other_files() {
        let (mut img, _) = sample();
        img.params = 2;
        assert!(run(&img.build()).unwrap_err().to_string().contains("differencing"));
        assert!(run(&[]).is_err());
        assert!(run(&vec![0; 2 << 20]).unwrap_err().to_string().contains("not a VHDX"));
    }

    #[test]
    fn refuses_absurd_values() {
        let good = sample().0.build();
        let sup = (4 << 20) + 1024; // the first stored block follows the bookkeeping
        let gdt = (4 << 20) + 4096;
        let max = u64::MAX.to_le_bytes();
        for (what, at, bytes) in [
            ("no block size", ITEMS, &[0, 0, 0, 0][..]),
            ("block size 3 MB", ITEMS, &[0, 0, 0x30, 0]),
            ("block size 2 GB", ITEMS, &[0, 0, 0, 0x80]),
            ("no disk size", ITEMS + 16, &[0; 8]),
            ("disk size not in sectors", ITEMS + 16, &[1]),
            ("endless disk", ITEMS + 16, &max),
            ("64 TB disk with a 1 MB table", ITEMS + 16, &[0, 0, 0, 0, 0, 0x40, 0, 0]),
            ("sector size", ITEMS + 32, &[1]),
            ("item outside the metadata", META + 32 + 16, &max[..4]),
            ("missing item", META + 32, &[0]),
            ("item count", META + 10, &max[..2]),
            ("block state", BAT, &[5]),
            ("block past the end of the file", BAT, &[6, 0, 0xF0, 0xFF]),
            ("block at an impossible offset", BAT, &max),
            ("ext4 block size", sup + 0x18, &[40]),
            ("ext4 larger than its disk", sup + 0x150, &[1]),
            ("more free than there is", sup + 0xC, &max[..4]),
            ("first block", sup + 0x14, &[2]),
            ("empty groups", sup + 0x20, &[0; 4]),
            ("groups larger than a map", sup + 0x20, &max[..4]),
            ("descriptor size", sup + 0xFE, &[3, 0]),
            ("inodes per group", sup + 0x28, &max[..4]),
            ("block map outside the filesystem", gdt, &max[..4]),
            ("inode table outside the filesystem", gdt + 0x28, &[1]),
        ] {
            let mut f = good.clone();
            put(&mut f, at, bytes);
            assert!(run(&f).is_err(), "{what}");
        }
        for (what, table, at, bytes) in [
            ("log longer than the file", HEADERS[1], 68, &max[..4]),
            ("version", HEADERS[1], 66, &[9]),
            ("region count", REGION_TABLES[0], 8, &max[..4]),
            ("region outside the file", REGION_TABLES[0], 16 + 16, &max),
            ("region over the headers", REGION_TABLES[0], 16 + 16, &[0; 8]),
            ("short block table", REGION_TABLES[0], 16 + 24, &[8, 0, 0, 0]),
            ("unknown region that matters", REGION_TABLES[0], 16, &[0]),
        ] {
            let mut f = good.clone();
            let t = &mut f[table as usize..][..if table < REGION_TABLES[0] { 4096 } else { TABLE_LEN }];
            put(t, at, bytes);
            seal(t);
            assert!(run(&f).is_err(), "{what}");
        }
    }

    #[test]
    fn damage_never_panics() {
        let good = sample().0.build();
        // Cut short anywhere, it is an error: every block of this file is accounted for.
        for cut in (0..good.len()).step_by(37_123).chain([good.len() - 1]) {
            assert!(run(&good[..cut]).is_err(), "cut at {cut}");
        }
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as usize % n
        };
        let spots = [(META + 32, 96), (ITEMS, 48), (BAT, 512 * 8), ((4 << 20) + 1024, 1024), ((4 << 20) + 4096, 256)];
        let mut f = good;
        for round in 0..20_000 {
            if round == 10_000 {
                // The same with a log to replay, which makes the checks less strict.
                for h in HEADERS {
                    let h = &mut f[h as usize..][..4096];
                    h[48] = 1;
                    seal(h);
                }
            }
            let mut undo = Vec::new();
            for _ in 0..=rnd(3) {
                let (at, n) = spots[rnd(spots.len())];
                let i = at + rnd(n);
                undo.push((i, f[i]));
                f[i] = match rnd(3) {
                    0 => 0xFF,
                    1 => 0,
                    _ => rnd(256) as u8,
                };
            }
            // The odd numbers it still accepts are fine, as long as they stay sane.
            if let Ok(u) = run(&f) {
                assert!(u.reclaimable <= u.file);
            }
            for (i, b) in undo.into_iter().rev() {
                f[i] = b;
            }
        }
    }

    #[test]
    fn a_file_on_disk_and_one_in_use() {
        let dir = std::env::temp_dir().join(format!("vt-vdisk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("small.vhdx");
        std::fs::write(&p, sample().0.build()).unwrap();
        let path = p.to_string_lossy().into_owned();
        let u = inspect(&path);
        let held = File::options().read(true).share_mode(0).open(&p).unwrap();
        let busy = inspect(&path);
        drop(held);
        // Someone who writes to it without shutting others out doesn't stop us, or we them.
        let writer = File::options().read(true).write(true).open(&p).unwrap();
        let shared = inspect(&path);
        drop(writer);
        let missing = inspect(&dir.join("none.vhdx").to_string_lossy());
        std::fs::remove_dir_all(&dir).unwrap();
        // The drive may compress it, so only an upper limit is certain.
        assert!(u.as_ref().unwrap().file <= 11 * MB && shared.unwrap() == u.unwrap());
        assert!(busy.unwrap_err().is::<InUse>());
        assert!(!missing.unwrap_err().is::<InUse>());
    }
}
