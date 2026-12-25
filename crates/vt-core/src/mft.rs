//! Fast scan: read an NTFS volume's file table ($MFT) directly.
//!
//! Needs administrator rights, because it opens the raw volume (`\\.\C:`).
//! The table is read in large sequential chunks on one thread while rayon parses
//! records in parallel. Each FILE record yields its name(s) and parent(s),
//! times, attributes and stream sizes. Extension records (attributes that spilled
//! out of the base record) are merged into their base by the `base record` field,
//! so `$ATTRIBUTE_LIST` never has to be followed.
//!
//! Size rules:
//! - logical size = the unnamed `$DATA` stream's real size;
//! - allocated size = clusters held by every `$DATA` stream, named ones included
//!   (WOF-compressed files keep their bytes in a named stream). Compressed and
//!   sparse streams report actual clusters, not the rounded length. Resident data
//!   lives inside the record and holds no clusters;
//! - a file with several hard links is counted once, under its first name that
//!   hangs off the root. The other names are flagged [`F_LINK_ALIAS`] with zero size.
//!
//! Everything read from disk is bounds-checked. A malformed record is skipped, never trusted.

use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::sync_channel;

use rayon::prelude::*;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, SetFilePointerEx, FILE_BEGIN, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::model::*;
use crate::walk::{attr_flags, is_link_tag, IO_REPARSE_TAG_WOF};
use crate::win::{last_error, now_unix, wide_nul, Handle};
use crate::Progress;

const GENERIC_READ: u32 = 0x8000_0000;
const ROOT_FRN: usize = 5;
const CHUNK: usize = 8 << 20;

// Record header flags & packed reparse bits in Table::flags (zero extra RAM).
const REC_IN_USE: u16 = 1;
const REC_DIR: u16 = 2;
const REC_HAS_REPARSE_TAG: u16 = 4;
const REC_IS_LINK: u16 = 8;
const REC_WOF: u16 = 16;

/// `$BadClus`. Its `$Bad` stream claims the whole volume as allocated but holds only
/// the bad clusters, without the sparse flag that would say so.
const BADCLUS: usize = 8;

/// Scans the NTFS volume `letter` (e.g. `'C'`).
pub fn scan_volume(letter: char, progress: &Progress) -> anyhow::Result<Tree> {
    let started = now_unix();
    let t0 = std::time::Instant::now();
    let letter = letter.to_ascii_uppercase();
    let dev = wide_nul(&format!("\\\\.\\{letter}:"));
    let h = unsafe {
        CreateFileW(dev.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_SEQUENTIAL_SCAN, std::ptr::null_mut())
    };
    let vol = Handle::valid(h).ok_or_else(|| {
        let e = last_error();
        if e == 5 {
            anyhow::anyhow!("fast scan needs administrator rights")
        } else {
            anyhow::anyhow!("can't open volume {letter}: (error {e})")
        }
    })?;

    let mut vd: NTFS_VOLUME_DATA_BUFFER = unsafe { std::mem::zeroed() };
    let mut got = 0u32;
    let ok = unsafe {
        DeviceIoControl(vol.0, FSCTL_GET_NTFS_VOLUME_DATA, std::ptr::null(), 0, (&mut vd as *mut NTFS_VOLUME_DATA_BUFFER).cast(), std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32, &mut got, std::ptr::null_mut())
    };
    anyhow::ensure!(ok != 0, "{letter}: is not an NTFS volume");
    let cluster = vd.BytesPerCluster as u64;
    let rec_size = vd.BytesPerFileRecordSegment as usize;
    // Raw volume reads must start and end on sector boundaries: 512 on most disks,
    // 4096 on 4Kn ones. Clusters are whole sectors, so extent starts are aligned.
    let sector = vd.BytesPerSector as usize;
    anyhow::ensure!(
        sector >= 512 && sector.is_power_of_two() && cluster.is_power_of_two() && cluster.is_multiple_of(sector as u64) && (512..=65536).contains(&rec_size) && rec_size.is_multiple_of(512),
        "unexpected NTFS geometry"
    );

    // Record 0 is $MFT itself. Its $DATA runlist says where the rest of the table lives.
    let mut rec0 = vec![0u8; rec_size.max(cluster as usize).div_ceil(sector) * sector];
    read_at(&vol, vd.MftStartLcn as u64 * cluster, &mut rec0)?;
    rec0.truncate(rec_size);
    anyhow::ensure!(apply_fixups(&mut rec0), "$MFT record is damaged");
    let runs = mft_extents(&rec0, cluster, sector, rec_size, |off, buf| read_at(&vol, off, buf).is_ok())
        .ok_or_else(|| anyhow::anyhow!("can't locate the file table"))?;
    let valid = vd.MftValidDataLength as u64;
    let covered = runs.iter().fold(0u64, |s, r| s.saturating_add(r.1.saturating_mul(cluster)));
    anyhow::ensure!(covered >= valid, "file table is too fragmented for fast scan; use the standard scan");
    let n_records = (valid / rec_size as u64) as usize;
    anyhow::ensure!(n_records > ROOT_FRN, "file table has no root directory");
    progress.records_total.store(n_records as u64, Relaxed);

    // Reader thread → parser. Two chunks in flight keeps the disk busy while rayon parses.
    let (tx, rx) = sync_channel::<anyhow::Result<(usize, Vec<u8>)>>(2);
    let cancel = &progress.cancel;
    let mut table = Table::new(n_records);
    std::thread::scope(|s| -> anyhow::Result<()> {
        s.spawn(|| {
            // Owned here, so the channel closes when this thread is done.
            let tx = tx;
            let r = stream_records(&runs, cluster, sector, rec_size, n_records, cancel, |off, buf| read_at(&vol, off, buf), |frn, buf| {
                tx.send(Ok((frn, buf))).is_ok()
            });
            if let Err(e) = r {
                let _ = tx.send(Err(e));
            }
        });
        for msg in rx {
            let (frn0, mut buf) = msg?;
            let parsed: Vec<Parsed> = buf
                .par_chunks_mut(rec_size)
                .enumerate()
                // Handing out single records costs more than parsing them when the PC is busy.
                .with_min_len(1024)
                .fold(Parsed::default, |mut acc, (k, rec)| {
                    parse_record(frn0 + k, n_records, rec, &mut acc);
                    acc
                })
                .collect();
            for p in parsed {
                table.merge(p);
            }
            progress.records.fetch_add((buf.len() / rec_size) as u64, Relaxed);
            progress.files.store(table.names.len() as u64, Relaxed);
        }
        Ok(())
    })?;
    anyhow::ensure!(!cancel.load(Relaxed), "scan cancelled");

    let root = format!("{letter}:\\");
    let raw = table.into_raw(&root);
    let meta = ScanMeta {
        root_path: root,
        mode: "mft".into(),
        started,
        duration_ms: t0.elapsed().as_millis() as u64,
        denied: 0,
        volume_total: vd.TotalClusters as u64 * cluster,
        volume_free: vd.FreeClusters as u64 * cluster,
    };
    Ok(Tree::from_raw(raw, meta))
}

fn read_at(vol: &Handle, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
    unsafe {
        anyhow::ensure!(SetFilePointerEx(vol.0, offset as i64, std::ptr::null_mut(), FILE_BEGIN) != 0, "seek failed (error {})", last_error());
        let mut done = 0usize;
        while done < buf.len() {
            let mut n = 0u32;
            let want = (buf.len() - done).min(1 << 30) as u32;
            anyhow::ensure!(ReadFile(vol.0, buf[done..].as_mut_ptr(), want, &mut n, std::ptr::null_mut()) != 0, "volume read failed (error {})", last_error());
            anyhow::ensure!(n > 0, "unexpected end of volume");
            done += n as usize;
        }
    }
    Ok(())
}

/// Reads the table's extents in order and hands whole records to `emit` as
/// (first record number, bytes). Every read is whole sectors at a sector-aligned
/// offset. Extents need not hold whole records: a record split across two extents
/// is carried over and completed by the next read. Fails if the extents run out
/// before `n_records` records. Stops quietly on cancel or when `emit` returns false.
#[allow(clippy::too_many_arguments)]
fn stream_records(
    runs: &[(u64, u64)],
    cluster: u64,
    sector: usize,
    rec_size: usize,
    n_records: usize,
    cancel: &AtomicBool,
    mut read: impl FnMut(u64, &mut [u8]) -> anyhow::Result<()>,
    mut emit: impl FnMut(usize, Vec<u8>) -> bool,
) -> anyhow::Result<()> {
    let mut frn = 0usize;
    let mut carry: Vec<u8> = Vec::new();
    for &(lcn, clusters) in runs {
        let (Some(mut off), Some(len)) = (lcn.checked_mul(cluster), clusters.checked_mul(cluster)) else { anyhow::bail!("file table extent out of range") };
        let end = off.checked_add(len).ok_or_else(|| anyhow::anyhow!("file table extent out of range"))?;
        while off < end && frn < n_records {
            if cancel.load(Relaxed) {
                return Ok(());
            }
            // `end - off`, CHUNK and the rounded need are all whole sectors.
            let need = (n_records - frn) * rec_size - carry.len();
            let want = ((end - off) as usize).min(CHUNK).min(need.div_ceil(sector) * sector);
            let mut buf = std::mem::take(&mut carry);
            let have = buf.len();
            buf.resize(have + want, 0);
            read(off, &mut buf[have..])?;
            off += want as u64;
            let n = (buf.len() / rec_size).min(n_records - frn);
            carry = buf.split_off(n * rec_size);
            if n == 0 {
                continue;
            }
            if !emit(frn, buf) {
                return Ok(());
            }
            frn += n;
        }
    }
    anyhow::ensure!(frn >= n_records || cancel.load(Relaxed), "file table ends early ({frn} of {n_records} records); use the standard scan");
    Ok(())
}

// ---- bounds-checked little-endian reads ----

fn u8_at(b: &[u8], o: usize) -> Option<u8> {
    b.get(o).copied()
}
fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Undoes NTFS's multi-sector protection: the last two bytes of every 512-byte
/// stride were swapped for a check value when the record was written.
pub(crate) fn apply_fixups(rec: &mut [u8]) -> bool {
    if rec.get(0..4) != Some(b"FILE") {
        return false;
    }
    let (Some(usa_off), Some(usa_count)) = (u16_at(rec, 4), u16_at(rec, 6)) else { return false };
    let (usa_off, usa_count) = (usa_off as usize, usa_count as usize);
    if usa_count < 2 || usa_count - 1 > rec.len() / 512 || usa_off + usa_count * 2 > rec.len() {
        return false;
    }
    let check = [rec[usa_off], rec[usa_off + 1]];
    for i in 1..usa_count {
        let end = i * 512 - 2;
        if rec[end..end + 2] != check {
            return false;
        }
        let v = [rec[usa_off + i * 2], rec[usa_off + i * 2 + 1]];
        rec[end..end + 2].copy_from_slice(&v);
    }
    true
}

/// Decodes a runlist into (lcn, clusters) extents. Sparse runs are skipped.
pub(crate) fn decode_runs(b: &[u8]) -> Option<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut lcn: i64 = 0;
    loop {
        let hdr = *b.get(pos)?;
        if hdr == 0 {
            return Some(out);
        }
        let (len_n, off_n) = ((hdr & 0xF) as usize, (hdr >> 4) as usize);
        pos += 1;
        if len_n == 0 || len_n > 8 || off_n > 8 {
            return None;
        }
        let mut len = 0u64;
        for k in 0..len_n {
            len |= (*b.get(pos + k)? as u64) << (8 * k);
        }
        pos += len_n;
        if off_n > 0 {
            let mut d: i64 = 0;
            for k in 0..off_n {
                d |= (*b.get(pos + k)? as i64) << (8 * k);
            }
            let shift = 64 - 8 * off_n as u32;
            d = (d << shift) >> shift; // sign-extend
            lcn = lcn.checked_add(d)?;
            if lcn < 0 {
                return None;
            }
            out.push((lcn as u64, len));
        }
        pos += off_n;
    }
}

/// Iterates (type, attribute bytes) over a fixed-up record.
fn attrs(rec: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut pos = u16_at(rec, 0x14).unwrap_or(0) as usize;
    let used = (u32_at(rec, 0x18).unwrap_or(0) as usize).min(rec.len());
    std::iter::from_fn(move || {
        let ty = u32_at(rec, pos)?;
        if ty == 0xFFFF_FFFF {
            return None;
        }
        let len = u32_at(rec, pos + 4)? as usize;
        if len < 16 || pos + len > used {
            return None;
        }
        let a = &rec[pos..pos + len];
        pos += len;
        Some((ty, a))
    })
}

/// The unnamed, non-resident `$DATA` pieces in one record, as (first VCN, extents).
fn data_pieces(rec: &[u8]) -> Option<Vec<(u64, Vec<(u64, u64)>)>> {
    let mut out = Vec::new();
    for (ty, a) in attrs(rec) {
        if ty == 0x80 && u8_at(a, 8)? == 1 && u8_at(a, 9)? == 0 {
            let ro = u16_at(a, 0x20)? as usize;
            out.push((u64_at(a, 0x10)?, decode_runs(a.get(ro..)?)?));
        }
    }
    Some(out)
}

/// Every extent of the file table, in order. A large table's runlist doesn't fit in
/// record 0: record 0 then has an `$ATTRIBUTE_LIST` naming the extension records that
/// hold the later pieces. `read(offset, buf)` reads whole sectors from the volume.
/// Fails if a piece is missing or the pieces don't line up.
fn mft_extents(rec0: &[u8], cluster: u64, sector: usize, rec_size: usize, mut read: impl FnMut(u64, &mut [u8]) -> bool) -> Option<Vec<(u64, u64)>> {
    let mut pieces = data_pieces(rec0)?;
    let list = attrs(rec0).find(|(ty, _)| *ty == 0x20).map(|(_, a)| a);
    if let Some(a) = list {
        let bytes = if u8_at(a, 8)? == 0 {
            let (len, off) = (u32_at(a, 0x10)? as usize, u16_at(a, 0x14)? as usize);
            a.get(off..off.checked_add(len)?)?.to_vec()
        } else {
            let real = usize::try_from(u64_at(a, 0x30)?).ok()?;
            if real > 16 << 20 {
                return None;
            }
            let ro = u16_at(a, 0x20)? as usize;
            let mut buf = Vec::with_capacity(real);
            for (lcn, n) in decode_runs(a.get(ro..)?)? {
                if buf.len() >= real {
                    break;
                }
                let want = usize::try_from(n.checked_mul(cluster)?).ok()?.min((real - buf.len()).div_ceil(sector) * sector);
                let mut chunk = vec![0u8; want];
                if !read(lcn.checked_mul(cluster)?, &mut chunk) {
                    return None;
                }
                buf.extend_from_slice(&chunk);
            }
            buf.truncate(real);
            buf
        };
        // Entries: type u32, length u16, name length u8, ..., segment reference at 0x10.
        let mut frns = Vec::new();
        let mut pos = 0usize;
        while pos + 0x1A <= bytes.len() {
            let len = u16_at(&bytes, pos + 4)? as usize;
            if len < 0x1A {
                return None;
            }
            let frn = u64_at(&bytes, pos + 0x10)? & 0xFFFF_FFFF_FFFF;
            if u32_at(&bytes, pos)? == 0x80 && u8_at(&bytes, pos + 6)? == 0 && frn != 0 && !frns.contains(&frn) {
                frns.push(frn);
            }
            pos += len;
        }
        // Extension records live in the table itself, so each must sit in a part already
        // known. Retry until no more can be placed.
        while !frns.is_empty() {
            let before = frns.len();
            let mut i = 0;
            while i < frns.len() {
                let byte = frns[i].checked_mul(rec_size as u64)?;
                let Some(at) = vcn_to_byte(&pieces, cluster, byte, rec_size as u64) else {
                    i += 1;
                    continue;
                };
                let start = at - at % sector as u64;
                let skip = (at - start) as usize;
                let mut buf = vec![0u8; (skip + rec_size).div_ceil(sector) * sector];
                if !read(start, &mut buf) {
                    return None;
                }
                let mut rec = buf[skip..skip + rec_size].to_vec();
                // It must be a valid extension record of record 0.
                if !apply_fixups(&mut rec) || u64_at(&rec, 0x20)? & 0xFFFF_FFFF_FFFF != 0 {
                    return None;
                }
                pieces.extend(data_pieces(&rec)?);
                frns.swap_remove(i);
            }
            if frns.len() == before {
                return None;
            }
        }
    }
    pieces.sort_by_key(|p| p.0);
    let mut out = Vec::new();
    let mut vcn = 0u64;
    for (start, runs) in pieces {
        if start != vcn {
            return None;
        }
        for (lcn, n) in runs {
            vcn = vcn.checked_add(n)?;
            out.push((lcn, n));
        }
    }
    Some(out)
}

/// The volume offset of `len` bytes at `byte` into the table, if all of them lie in one
/// known extent.
fn vcn_to_byte(pieces: &[(u64, Vec<(u64, u64)>)], cluster: u64, byte: u64, len: u64) -> Option<u64> {
    for (start, runs) in pieces {
        let mut from = start.checked_mul(cluster)?;
        for &(lcn, n) in runs {
            let size = n.checked_mul(cluster)?;
            if byte >= from && byte.checked_add(len)? <= from.checked_add(size)? {
                return lcn.checked_mul(cluster)?.checked_add(byte - from);
            }
            from = from.checked_add(size)?;
        }
    }
    None
}

#[derive(Clone, Copy)]
struct RecInfo {
    frn: u32,
    base: u32,
    /// For an extension record, the sequence number its base reference expects.
    base_seq: u16,
    seq: u16,
    hdr_flags: u16,
    reparse_flags: u16,
    mtime: i64,
    attrs: u32,
    has_std: bool,
    size: u64,
    alloc: u64,
}

#[derive(Clone, Copy)]
struct NameInfo {
    frn: u32,
    /// Sequence number `frn` must have for this name to count (0: any).
    seq: u16,
    parent: u64,
    ns: u8,
    off: u32,
    len: u8,
}

#[derive(Default)]
struct Parsed {
    recs: Vec<RecInfo>,
    names: Vec<NameInfo>,
    buf: Vec<u16>,
}

/// Parses record `frn` of a table holding `n_records`.
fn parse_record(frn: usize, n_records: usize, rec: &mut [u8], out: &mut Parsed) {
    if !apply_fixups(rec) {
        return;
    }
    let rec: &[u8] = rec;
    let (Some(seq), Some(hdr_flags), Some(base_ref)) = (u16_at(rec, 0x10), u16_at(rec, 0x16), u64_at(rec, 0x20)) else { return };
    if hdr_flags & REC_IN_USE == 0 {
        return;
    }
    let base = (base_ref & 0xFFFF_FFFF_FFFF) as usize;
    let base_seq = (base_ref >> 48) as u16;
    let owner = if base != 0 { base } else { frn };
    // A base reference outside the table is garbage; trusting it would size the
    // per-record columns by it.
    if owner >= n_records || owner > u32::MAX as usize - 1 {
        return;
    }
    // Names in an extension record belong to the base only if its sequence matches.
    let name_seq = if owner == frn { seq } else { base_seq };
    let mut info = RecInfo { frn: frn as u32, base: owner as u32, base_seq, seq, hdr_flags, reparse_flags: 0, mtime: 0, attrs: 0, has_std: false, size: 0, alloc: 0 };
    for (ty, a) in attrs(rec) {
        let nonres = u8_at(a, 8) == Some(1);
        let name_len = u8_at(a, 9).unwrap_or(0);
        match ty {
            0x10 if !nonres => {
                let vo = u16_at(a, 0x14).unwrap_or(0) as usize;
                if let (Some(m), Some(at)) = (u64_at(a, vo + 8), u32_at(a, vo + 0x20)) {
                    info.mtime = filetime_to_unix(m as i64);
                    info.attrs = at;
                    info.has_std = true;
                }
            }
            0x30 if !nonres => {
                let vo = u16_at(a, 0x14).unwrap_or(0) as usize;
                let (Some(parent), Some(len), Some(ns)) = (u64_at(a, vo), u8_at(a, vo + 0x40), u8_at(a, vo + 0x41)) else { continue };
                let Some(raw) = a.get(vo + 0x42..vo + 0x42 + len as usize * 2) else { continue };
                let off = out.buf.len() as u32;
                out.buf.extend(raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])));
                out.names.push(NameInfo { frn: owner as u32, seq: name_seq, parent, ns, off, len });
            }
            0x80 => {
                if nonres {
                    // Only the first extent of a stream carries its sizes.
                    if u64_at(a, 0x10) != Some(0) || (owner == BADCLUS && name_len > 0) {
                        continue;
                    }
                    let mut alloc = u64_at(a, 0x28).unwrap_or(0);
                    if has_total_alloc(a, name_len) {
                        alloc = u64_at(a, 0x40).unwrap_or(alloc);
                    }
                    info.alloc = info.alloc.saturating_add(alloc);
                    if name_len == 0 {
                        info.size = info.size.saturating_add(u64_at(a, 0x30).unwrap_or(0));
                    }
                } else if name_len == 0 {
                    info.size = info.size.saturating_add(u32_at(a, 0x10).unwrap_or(0) as u64);
                }
            }
            0xC0 if !nonres => {
                // Resident $REPARSE_POINT: first 4 bytes of value are the reparse tag.
                // Non-resident 0xC0 leaves REC_HAS_REPARSE_TAG unset so we fail closed.
                let vo = u16_at(a, 0x14).unwrap_or(0) as usize;
                if let Some(tag) = u32_at(a, vo) {
                    info.reparse_flags |= REC_HAS_REPARSE_TAG;
                    if is_link_tag(tag) {
                        info.reparse_flags |= REC_IS_LINK;
                    }
                    if tag == IO_REPARSE_TAG_WOF {
                        info.reparse_flags |= REC_WOF;
                    }
                }
            }
            _ => {}
        }
    }
    out.recs.push(info);
}

/// Whether a non-resident attribute's header carries the "clusters actually held"
/// field at 0x40. Compressed and sparse streams have it; it pushes the header to
/// 0x48 bytes, so the name (or, unnamed, the runlist) must start at 0x48 or later.
/// A compressed stream must also name a compression unit (0x22). Sparse-only
/// streams are not gated on the unit: they may leave it at 0 and still fill 0x40.
fn has_total_alloc(a: &[u8], name_len: u8) -> bool {
    let flags = u16_at(a, 0x0C).unwrap_or(0);
    let runs_off = u16_at(a, 0x20).unwrap_or(0);
    let hdr_end = if name_len > 0 { runs_off.min(u16_at(a, 0x0A).unwrap_or(0)) } else { runs_off };
    if hdr_end < 0x48 || a.len() < 0x48 {
        return false;
    }
    if flags & 0x0001 != 0 {
        u8_at(a, 0x22).unwrap_or(0) != 0
    } else {
        flags & 0x8000 != 0
    }
}

/// Per-record columns indexed by file reference number.
struct Table {
    seq: Vec<u16>,
    flags: Vec<u16>, // REC_IN_USE | REC_DIR when the base record was seen
    mtime: Vec<i64>,
    attrs: Vec<u32>,
    size: Vec<u64>,
    alloc: Vec<u64>,
    names: Vec<NameInfo>,
    buf: Vec<u16>,
    /// Extension records, held back until every base record has been seen, since a
    /// base can sit later in the table than its extensions.
    ext: Vec<RecInfo>,
}

impl Table {
    fn new(n: usize) -> Table {
        Table {
            seq: vec![0; n],
            flags: vec![0; n],
            mtime: vec![0; n],
            attrs: vec![0; n],
            size: vec![0; n],
            alloc: vec![0; n],
            names: Vec::new(),
            buf: Vec::new(),
            ext: Vec::new(),
        }
    }

    fn add(&mut self, r: &RecInfo) {
        let b = r.base as usize;
        if r.has_std {
            self.mtime[b] = r.mtime;
            self.attrs[b] = r.attrs;
        }
        self.flags[b] |= r.reparse_flags;
        self.size[b] = self.size[b].saturating_add(r.size);
        self.alloc[b] = self.alloc[b].saturating_add(r.alloc);
    }

    fn merge(&mut self, p: Parsed) {
        for r in p.recs {
            let b = r.base as usize;
            // `parse_record` bounds `base`; this only guards a mismatched table size.
            if b >= self.seq.len() {
                continue;
            }
            if r.base != r.frn {
                self.ext.push(r);
                continue;
            }
            self.seq[b] = r.seq;
            self.flags[b] = (self.flags[b] & (REC_HAS_REPARSE_TAG | REC_IS_LINK | REC_WOF)) | (r.hdr_flags & (REC_IN_USE | REC_DIR));
            self.add(&r);
        }
        let shift = self.buf.len() as u32;
        self.buf.extend_from_slice(&p.buf);
        self.names.extend(p.names.into_iter().map(|mut n| {
            n.off += shift;
            n
        }));
    }

    fn into_raw(mut self, root: &str) -> RawTree {
        let n = self.seq.len();
        // Extension records and their names count only if the base they name is an
        // in-use base record with the sequence number they expect (0: any).
        let live = |t: &Table, frn: usize, seq: u16| frn < n && t.flags[frn] & REC_IN_USE != 0 && (seq == 0 || t.seq[frn] == seq);
        for r in std::mem::take(&mut self.ext) {
            if live(&self, r.base as usize, r.base_seq) {
                self.add(&r);
            }
        }
        let mut names = std::mem::take(&mut self.names);
        names.retain(|g| live(&self, g.frn as usize, g.seq));
        self.names = names;

        // Keep long names; drop a DOS 8.3 alias when the file also has a long name (same parent).
        // Sorting puts each file's names together, Win32/POSIX names before DOS ones.
        let buf = std::mem::take(&mut self.buf);
        self.names.par_sort_unstable_by_key(|n| (n.frn, n.ns == 2, n.parent));
        let mut raw = RawTree::default();
        raw.names.reserve(buf.len());
        raw.nodes.reserve(self.names.len());
        let root_name: Vec<u16> = root.encode_utf16().collect();
        raw.push(NONE, &root_name, F_DIR, 0, 0, self.mtime.get(ROOT_FRN).copied().unwrap_or(0));

        let mut first_node = vec![NONE; n];
        if n > ROOT_FRN {
            first_node[ROOT_FRN] = 0;
        }
        let mut parent_frn: Vec<u64> = vec![0];
        // Files with several names, as (first node, name count, frn). Which name gets
        // the bytes is decided once parents are known.
        let mut multi: Vec<(u32, u32, u32)> = Vec::new();
        let mut i = 0;
        while i < self.names.len() {
            let frn = self.names[i].frn as usize;
            let mut j = i;
            while j < self.names.len() && self.names[j].frn as usize == frn {
                j += 1;
            }
            let group = &self.names[i..j];
            i = j;
            if frn == ROOT_FRN || frn >= n || self.flags[frn] & REC_IN_USE == 0 {
                continue;
            }
            let has_long = group.iter().any(|g| g.ns != 2);
            let mut emitted = 0u32;
            let first = raw.nodes.len() as u32;
            let dir = self.flags[frn] & REC_DIR != 0;
            let mut prev: Option<(u64, &[u16])> = None;
            for g in group {
                if g.ns == 2 && has_long {
                    continue;
                }
                let name = &buf[g.off as usize..g.off as usize + g.len as usize];
                if prev == Some((g.parent, name)) {
                    continue;
                }
                prev = Some((g.parent, name));
                let mut flags = attr_flags(self.attrs[frn]);
                let rf = self.flags[frn];
                if flags & F_REPARSE != 0 && rf & REC_HAS_REPARSE_TAG != 0 && rf & REC_IS_LINK == 0 {
                    flags &= !F_REPARSE;
                }
                if rf & REC_WOF != 0 {
                    flags |= F_WOF;
                }
                if dir {
                    flags |= F_DIR;
                } else {
                    flags &= !F_DIR;
                }
                let id = raw.push(NONE, name, flags, 0, 0, self.mtime[frn]);
                parent_frn.push(g.parent);
                if emitted == 0 {
                    first_node[frn] = id;
                }
                emitted += 1;
            }
            if !dir && emitted == 1 {
                raw.nodes[first as usize].size = self.size[frn];
                raw.nodes[first as usize].alloc = self.alloc[frn];
            } else if !dir && emitted > 1 {
                multi.push((first, emitted, frn as u32));
            }
        }
        // Resolve parents now that every record has a node. A parent reference whose
        // sequence number doesn't match points at a deleted-and-reused record: orphan.
        for (id, &pref) in parent_frn.iter().enumerate().skip(1) {
            let pfrn = (pref & 0xFFFF_FFFF_FFFF) as usize;
            let pseq = (pref >> 48) as u16;
            let ok = pfrn < n && (pseq == 0 || self.seq[pfrn] == pseq) && self.flags[pfrn] & REC_DIR != 0;
            raw.nodes[id].parent = if ok { first_node[pfrn] } else { NONE };
            if raw.nodes[id].parent == id as u32 {
                raw.nodes[id].parent = NONE;
            }
        }
        // A hard-linked file's bytes go to its first name that hangs off the root, so
        // they don't vanish with a name under a stale or orphaned folder.
        if !multi.is_empty() {
            let reach = reachable(&raw);
            for &(first, count, frn) in &multi {
                let ids = first..first + count;
                let primary = ids.clone().find(|&id| reach[id as usize]).unwrap_or(first);
                for id in ids {
                    let nd = &mut raw.nodes[id as usize];
                    if id == primary {
                        nd.size = self.size[frn as usize];
                        nd.alloc = self.alloc[frn as usize];
                        nd.flags |= F_SHARED;
                    } else {
                        nd.flags |= F_LINK_ALIAS;
                    }
                }
            }
        }
        raw
    }
}

/// Which raw nodes reach node 0 by parent links. Linear: each node is settled once,
/// and a cycle is caught when the walk meets a node already on its own path.
fn reachable(raw: &RawTree) -> Vec<bool> {
    const UNKNOWN: u8 = 0;
    const YES: u8 = 1;
    const NO: u8 = 2;
    const ON_PATH: u8 = 3;
    let n = raw.nodes.len();
    let mut st = vec![UNKNOWN; n];
    st[0] = YES;
    let mut path: Vec<usize> = Vec::new();
    for i in 0..n {
        let mut c = i;
        let verdict = loop {
            if c >= n {
                break NO; // NONE or out of range
            }
            match st[c] {
                YES => break YES,
                NO | ON_PATH => break NO,
                _ => {}
            }
            st[c] = ON_PATH;
            path.push(c);
            c = raw.nodes[c].parent as usize;
        };
        for k in path.drain(..) {
            st[k] = verdict;
        }
    }
    st.into_iter().map(|s| s == YES).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runlist_decoding() {
        // 0x21: 1-byte length, 2-byte offset. Run 1: 0x18 clusters at 0x5634.
        // Run 2: 0x31: 1-byte length 0x10, 3-byte offset delta -0x10 (0xFFFFF0) → lcn 0x5624.
        let b = [0x21, 0x18, 0x34, 0x56, 0x31, 0x10, 0xF0, 0xFF, 0xFF, 0x00];
        assert_eq!(decode_runs(&b).unwrap(), vec![(0x5634, 0x18), (0x5624, 0x10)]);
        // Sparse run (offset size 0) is skipped but doesn't move the LCN.
        let s = [0x01, 0x05, 0x11, 0x02, 0x10, 0x00];
        assert_eq!(decode_runs(&s).unwrap(), vec![(0x10, 2)]);
        assert!(decode_runs(&[0x21, 0x18]).is_none(), "truncated");
    }

    #[test]
    fn follows_the_attribute_list_of_a_large_table() {
        // A runlist of one run: `n` clusters at `lcn`.
        let run = |lcn: u8, n: u8| vec![0x11, n, lcn, 0];
        let piece = |vcn: u64, runs: Vec<u8>| {
            let mut a = nonresident_data(&[], 0, 0, None);
            a[0x10..0x18].copy_from_slice(&vcn.to_le_bytes());
            let ro = u16::from_le_bytes([a[0x20], a[0x21]]) as usize;
            a.truncate(ro);
            a.extend_from_slice(&runs);
            a.resize((a.len() + 7) & !7, 0);
            let len = a.len() as u32;
            a[4..8].copy_from_slice(&len.to_le_bytes());
            a
        };
        let entry = |ty: u32, vcn: u64, frn: u64| {
            let mut e = vec![0u8; 0x20];
            e[0..4].copy_from_slice(&ty.to_le_bytes());
            e[4..6].copy_from_slice(&0x20u16.to_le_bytes());
            e[8..16].copy_from_slice(&vcn.to_le_bytes());
            e[0x10..0x18].copy_from_slice(&frn.to_le_bytes());
            e
        };
        // 1 KiB clusters and records. Record 0's piece covers VCN 0-3 at LCN 10; record 2
        // (inside that piece, so at LCN 12) holds VCN 4-5 at LCN 40.
        let list: Vec<u8> = [entry(0x10, 0, 0), entry(0x80, 0, 0), entry(0x80, 4, 2)].concat();
        let rec0 = record(1, 1, 0, &[resident(0x20, &[], &list), piece(0, run(10, 4))]);
        let ext = record(1, 1, 0, &[piece(4, run(40, 2))]);
        let mut disk = vec![0u8; 64 * 1024];
        disk[12 * 1024..13 * 1024].copy_from_slice(&ext);
        let reader = |d: Vec<u8>| {
            move |off: u64, buf: &mut [u8]| {
                let o = off as usize;
                buf.copy_from_slice(&d[o..o + buf.len()]);
                true
            }
        };
        assert_eq!(mft_extents(&rec0, 1024, 512, 1024, reader(disk.clone())).unwrap(), vec![(10, 4), (40, 2)]);
        // Without a valid extension record there, the table can't be located.
        let mut blank = disk.clone();
        blank[12 * 1024..13 * 1024].fill(0);
        assert!(mft_extents(&rec0, 1024, 512, 1024, reader(blank)).is_none());
        // A table with no list is just record 0's runs.
        let small = record(1, 1, 0, &[piece(0, run(10, 4))]);
        assert_eq!(mft_extents(&small, 1024, 512, 1024, |_, _| false).unwrap(), vec![(10, 4)]);
    }

    /// Builds a 1 KiB FILE record with the given attributes, fixups applied as on disk.
    fn record(seq: u16, flags: u16, base: u64, attrs_bytes: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[0..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes()); // usa offset
        r[6..8].copy_from_slice(&3u16.to_le_bytes()); // usa count: check + 2 sectors
        r[0x10..0x12].copy_from_slice(&seq.to_le_bytes());
        r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        r[0x20..0x28].copy_from_slice(&base.to_le_bytes());
        let mut pos = 0x38;
        for a in attrs_bytes {
            r[pos..pos + a.len()].copy_from_slice(a);
            pos += a.len();
        }
        r[pos..pos + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&((pos + 8) as u32).to_le_bytes());
        // Protect: save last two bytes of each sector into the array, stamp check value 0xABCD.
        r[0x30..0x32].copy_from_slice(&0xABCDu16.to_le_bytes());
        for i in 1..3 {
            let end = i * 512 - 2;
            let saved = [r[end], r[end + 1]];
            r[0x30 + i * 2..0x32 + i * 2].copy_from_slice(&saved);
            r[end..end + 2].copy_from_slice(&0xABCDu16.to_le_bytes());
        }
        r
    }

    fn resident(ty: u32, name: &[u16], value: &[u8]) -> Vec<u8> {
        let name_off = 0x18usize;
        let value_off = (name_off + name.len() * 2 + 7) & !7;
        let len = (value_off + value.len() + 7) & !7;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&ty.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[9] = name.len() as u8;
        a[0x0A..0x0C].copy_from_slice(&(name_off as u16).to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[0x14..0x16].copy_from_slice(&(value_off as u16).to_le_bytes());
        for (k, c) in name.iter().enumerate() {
            a[name_off + k * 2..name_off + k * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        a[value_off..value_off + value.len()].copy_from_slice(value);
        a
    }

    fn nonresident_data(name: &[u16], real: u64, alloc: u64, total_alloc: Option<u64>) -> Vec<u8> {
        let name_off = 0x48usize;
        let runs_off = (name_off + name.len() * 2 + 7) & !7;
        let len = runs_off + 8;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&0x80u32.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[8] = 1;
        a[9] = name.len() as u8;
        a[0x0A..0x0C].copy_from_slice(&(name_off as u16).to_le_bytes());
        if total_alloc.is_some() {
            a[0x0C..0x0E].copy_from_slice(&0x8000u16.to_le_bytes()); // sparse
        }
        a[0x20..0x22].copy_from_slice(&(runs_off as u16).to_le_bytes());
        a[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
        a[0x30..0x38].copy_from_slice(&real.to_le_bytes());
        a[0x38..0x40].copy_from_slice(&real.to_le_bytes());
        a[0x40..0x48].copy_from_slice(&total_alloc.unwrap_or(0).to_le_bytes());
        for (k, c) in name.iter().enumerate() {
            a[name_off + k * 2..name_off + k * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        a
    }

    fn file_name(parent: u64, pseq: u16, ns: u8, name: &str) -> Vec<u8> {
        let w: Vec<u16> = name.encode_utf16().collect();
        let mut v = vec![0u8; 0x42 + w.len() * 2];
        v[0..8].copy_from_slice(&(parent | (pseq as u64) << 48).to_le_bytes());
        v[0x40] = w.len() as u8;
        v[0x41] = ns;
        for (k, c) in w.iter().enumerate() {
            v[0x42 + k * 2..0x44 + k * 2].copy_from_slice(&c.to_le_bytes());
        }
        resident(0x30, &[], &v)
    }

    fn std_info(mtime_ft: u64, attrs: u32) -> Vec<u8> {
        let mut v = vec![0u8; 0x48];
        v[8..16].copy_from_slice(&mtime_ft.to_le_bytes());
        v[0x20..0x24].copy_from_slice(&attrs.to_le_bytes());
        resident(0x10, &[], &v)
    }

    #[test]
    fn parses_records_into_a_tree() {
        let ft = 132_000_000_000_000_000u64; // 2019
        let mut recs: Vec<Vec<u8>> = (0..12).map(|_| vec![0u8; 1024]).collect(); // unused slots
        recs[5] = record(5, 3, 0, &[std_info(ft, 0x16), file_name(5, 5, 3, ".")]);
        // frn 6: directory "Users"
        recs[6] = record(1, 3, 0, &[std_info(ft, 0x10), file_name(5, 5, 3, "Users")]);
        // frn 7: file with a long name and its DOS alias, 1 MiB allocated, plus a WOF ADS.
        let ads: Vec<u16> = "WofCompressedData".encode_utf16().collect();
        recs[7] = record(
            1,
            1,
            0,
            &[std_info(ft, 0x20), file_name(6, 1, 1, "LongFileName.bin"), file_name(6, 1, 2, "LONGFI~1.BIN"), nonresident_data(&[], 5_000_000, 1 << 20, None)],
        );
        // frn 8: extension record of 7 holding the WOF stream.
        recs[8] = record(1, 1, 7 | (1u64 << 48), &[nonresident_data(&ads, 300_000, 0, Some(4096 * 70))]);
        // frn 9: hard-linked file in Users and root, resident data of 10 bytes.
        recs[9] = record(1, 1, 0, &[std_info(ft, 0x20), file_name(6, 1, 1, "a.txt"), file_name(5, 5, 1, "b.txt"), resident(0x80, &[], &[7u8; 10])]);
        // frn 10: child of a stale parent (seq mismatch) → orphan, dropped.
        recs[10] = record(1, 1, 0, &[std_info(ft, 0x20), file_name(6, 9, 1, "ghost.txt")]);
        // frn 11: deleted (not in use).
        recs[11] = record(1, 0, 0, &[file_name(6, 1, 1, "deleted.txt")]);

        let mut table = Table::new(12);
        let mut acc = Parsed::default();
        for (frn, r) in recs.iter_mut().enumerate() {
            parse_record(frn, 12, r, &mut acc);
        }
        table.merge(acc);
        let t = Tree::from_raw(table.into_raw("C:\\"), ScanMeta::default());

        let users = t.find_path("C:\\Users").expect("Users");
        assert!(t.is_dir(users));
        let big = t.find_path("C:\\Users\\LongFileName.bin").expect("long name kept");
        assert!(t.find_path("C:\\Users\\LONGFI~1.BIN").is_none(), "DOS alias dropped");
        assert_eq!(t.size(big), 5_000_000);
        assert_eq!(t.alloc(big), (1 << 20) + 4096 * 70, "WOF stream's real clusters added");
        let a = t.find_path("C:\\Users\\a.txt").unwrap();
        let b = t.find_path("C:\\b.txt").unwrap();
        let (primary, alias) = if t.size(a) > 0 { (a, b) } else { (b, a) };
        assert_eq!(t.size(primary), 10);
        assert_eq!(t.alloc(primary), 0, "resident data holds no clusters");
        assert!(t.flags(alias) & F_LINK_ALIAS != 0);
        assert!(t.find_path("C:\\Users\\ghost.txt").is_none());
        assert!(t.find_path("C:\\Users\\deleted.txt").is_none());
        assert_eq!(t.files(0), 3, "big.bin + both links of the hard-linked file");
        assert_eq!(t.size(0), 5_000_010, "hard link counted once");
        assert_eq!(t.mtime(big), filetime_to_unix(ft as i64));
    }

    #[test]
    fn rejects_bad_fixups() {
        let mut r = record(1, 1, 0, &[]);
        r[510] ^= 0xFF;
        assert!(!apply_fixups(&mut r));
    }

    /// Parses `recs` (index = record number) into a tree, the way `scan_volume` does.
    fn build(recs: &mut [Vec<u8>]) -> Tree {
        let n = recs.len();
        let mut table = Table::new(n);
        let mut acc = Parsed::default();
        for (frn, r) in recs.iter_mut().enumerate() {
            parse_record(frn, n, r, &mut acc);
        }
        table.merge(acc);
        assert_eq!(table.seq.len(), n, "columns never resized");
        Tree::from_raw(table.into_raw("C:\\"), ScanMeta::default())
    }

    fn root_rec() -> Vec<u8> {
        record(5, 3, 0, &[std_info(0, 0x16), file_name(5, 5, 3, ".")])
    }

    #[test]
    fn bad_cluster_stream_is_not_counted() {
        let mut recs: Vec<Vec<u8>> = (0..10).map(|_| vec![0u8; 1024]).collect();
        recs[5] = root_rec();
        // `$BadClus:$Bad` claims the whole volume; its unnamed stream is empty.
        let bad: Vec<u16> = "$Bad".encode_utf16().collect();
        recs[8] = record(1, 1, 0, &[std_info(0, 0x06), file_name(5, 5, 3, "$BadClus"), resident(0x80, &[], &[]), nonresident_data(&bad, 1 << 40, 1 << 40, None)]);
        recs[9] = record(1, 1, 0, &[std_info(0, 0x20), file_name(5, 5, 1, "a.bin"), nonresident_data(&[], 100, 4096, None)]);
        let t = build(&mut recs);
        assert_eq!(t.alloc(t.find_path("C:\\$BadClus").unwrap()), 0);
        assert_eq!(t.alloc(0), 4096);
    }

    #[test]
    fn bad_base_reference_is_ignored() {
        let mut recs: Vec<Vec<u8>> = (0..12).map(|_| vec![0u8; 1024]).collect();
        recs[5] = root_rec();
        // frn 3: extension of frn 9, stored before its base. Must still be merged.
        recs[3] = record(1, 1, 9 | (1u64 << 48), &[nonresident_data(&[0x41], 0, 4096 * 3, None)]);
        recs[7] = record(1, 1, 0, &[std_info(0, 0x20), file_name(5, 5, 1, "seven.bin"), nonresident_data(&[], 100, 4096, None)]);
        // frn 8: claims base frn 7 but with sequence 2; 7 has sequence 1. Stale, ignored.
        recs[8] = record(1, 1, 7 | (2u64 << 48), &[nonresident_data(&[0x41], 0, 4096 * 50, None), file_name(5, 5, 1, "stale.txt")]);
        recs[9] = record(1, 1, 0, &[std_info(0, 0x20), file_name(5, 5, 1, "nine.bin"), nonresident_data(&[], 100, 4096, None)]);
        // frn 10, 11: base references past the end of the table, one near 4 billion.
        recs[10] = record(1, 1, 0xFFFF_FFF0 | (1u64 << 48), &[nonresident_data(&[], 1, 4096 * 99, None)]);
        recs[11] = record(1, 1, 12 | (1u64 << 48), &[nonresident_data(&[], 1, 4096 * 99, None)]);

        let mut acc = Parsed::default();
        parse_record(10, 12, &mut recs[10].clone(), &mut acc);
        parse_record(11, 12, &mut recs[11].clone(), &mut acc);
        assert!(acc.recs.is_empty(), "out-of-range base dropped at parse time");

        let t = build(&mut recs);
        assert_eq!(t.alloc(t.find_path("C:\\seven.bin").unwrap()), 4096, "stale extension not added");
        assert!(t.find_path("C:\\stale.txt").is_none(), "stale extension's name dropped");
        assert_eq!(t.alloc(t.find_path("C:\\nine.bin").unwrap()), 4096 * 4, "early extension merged");
        assert_eq!(t.alloc(0), 4096 * 5);
    }

    fn with_flags(mut a: Vec<u8>, flags: u16, cu: u8) -> Vec<u8> {
        a[0x0C..0x0E].copy_from_slice(&flags.to_le_bytes());
        a[0x22] = cu;
        a
    }

    fn alloc_of(attr: Vec<u8>) -> u64 {
        let mut acc = Parsed::default();
        parse_record(1, 2, &mut record(1, 1, 0, &[attr]), &mut acc);
        acc.recs[0].alloc
    }

    #[test]
    fn total_alloc_needs_a_compression_unit() {
        let a = || nonresident_data(&[], 100_000, 8192 * 4, Some(8192));
        assert_eq!(alloc_of(with_flags(a(), 0x0001, 0)), 8192 * 4, "compressed, unit 0: 0x40 not trusted");
        assert_eq!(alloc_of(with_flags(a(), 0x0001, 4)), 8192, "compressed, unit 16 clusters");
        assert_eq!(alloc_of(with_flags(a(), 0x8000, 0)), 8192, "sparse-only streams may leave the unit at 0");
        assert_eq!(alloc_of(with_flags(a(), 0, 4)), 8192 * 4, "neither flag: no 0x40 field");
        // Header too short for the field: an unnamed stream whose runlist starts at 0x40.
        let mut short = with_flags(a(), 0x0001, 4);
        short[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
        short[0x0A..0x0C].copy_from_slice(&0x40u16.to_le_bytes());
        assert_eq!(alloc_of(short), 8192 * 4, "0x40 is the runlist here");
    }

    #[test]
    fn sizes_saturate() {
        let huge = u64::MAX / 2 + 1;
        let mut acc = Parsed::default();
        let r = &mut record(1, 1, 0, &[nonresident_data(&[], huge, huge, None), nonresident_data(&[0x41], 0, huge, None)]);
        parse_record(1, 2, r, &mut acc);
        assert_eq!(acc.recs[0].alloc, u64::MAX);
        let mut table = Table::new(2);
        let ext = RecInfo { frn: 0, base: 1, base_seq: 0, ..acc.recs[0] };
        table.merge(acc);
        table.add(&ext);
        assert_eq!(table.alloc[1], u64::MAX);
    }

    #[test]
    fn hard_link_bytes_go_to_a_reachable_name() {
        let mut recs: Vec<Vec<u8>> = (0..12).map(|_| vec![0u8; 1024]).collect();
        recs[5] = root_rec();
        // frn 4: a valid directory whose own parent reference is stale, so it hangs off nothing.
        recs[4] = record(1, 3, 0, &[std_info(0, 0x10), file_name(5, 9, 1, "Lost")]);
        // frn 9: two links. The name under frn 4 sorts first (lower parent), but only
        // the one in the root is reachable.
        recs[9] = record(1, 1, 0, &[std_info(0, 0x20), file_name(4, 1, 1, "a.bin"), file_name(5, 5, 1, "b.bin"), nonresident_data(&[], 9000, 12288, None)]);
        let t = build(&mut recs);
        let b = t.find_path("C:\\b.bin").expect("root link kept");
        assert_eq!((t.size(b), t.alloc(b)), (9000, 12288));
        assert_eq!(t.flags(b) & F_LINK_ALIAS, 0);
        assert!(t.flags(b) & F_SHARED != 0, "the name carrying the bytes says they're shared");
        assert_eq!(t.alloc(0), 12288, "bytes not lost with the orphaned name");
    }

    /// An in-memory volume: `table` laid out over `runs`, everything else 0xEE.
    fn disk_for(table: &[u8], runs: &[(u64, u64)], cluster: u64) -> Vec<u8> {
        let end = runs.iter().map(|r| (r.0 + r.1) * cluster).max().unwrap() as usize;
        let mut d = vec![0xEE; end];
        let mut pos = 0;
        for &(lcn, n) in runs {
            let (o, len) = ((lcn * cluster) as usize, ((n * cluster) as usize).min(table.len() - pos));
            d[o..o + len].copy_from_slice(&table[pos..pos + len]);
            pos += len;
        }
        d
    }

    fn stream(runs: &[(u64, u64)], cluster: u64, sector: usize, rec_size: usize, n: usize) -> anyhow::Result<Vec<u8>> {
        let table: Vec<u8> = (0..n).flat_map(|k| vec![k as u8 + 1; rec_size]).collect();
        let disk = disk_for(&table, runs, cluster);
        let mut got = Vec::new();
        let mut next = 0;
        stream_records(
            runs,
            cluster,
            sector,
            rec_size,
            n,
            &AtomicBool::new(false),
            |off, buf| {
                assert!(off as usize % sector == 0 && buf.len() % sector == 0, "unaligned read {off}+{}", buf.len());
                buf.copy_from_slice(&disk[off as usize..off as usize + buf.len()]);
                Ok(())
            },
            |frn, buf| {
                assert_eq!(frn, next);
                assert_eq!(buf.len() % rec_size, 0);
                next += buf.len() / rec_size;
                got.extend_from_slice(&buf);
                true
            },
        )?;
        assert_eq!(got, table);
        Ok(got)
    }

    #[test]
    fn records_split_across_runs() {
        // 512-byte clusters, 1 KiB records: the first run holds one and a half records.
        stream(&[(0, 3), (10, 7)], 512, 512, 1024, 5).unwrap();
        // 4Kn disk: 4 KiB sectors and clusters, 1 KiB records, 6 records over two runs.
        stream(&[(2, 1), (5, 1)], 4096, 4096, 1024, 6).unwrap();
        // Many tiny runs, each splitting a record.
        let runs: Vec<(u64, u64)> = (0..9).map(|k| (k * 3, 1)).collect();
        stream(&runs, 512, 512, 1024, 4).unwrap();
        // The extents end one cluster short: an error, not a quietly short table.
        let e = stream(&[(0, 3), (10, 6)], 512, 512, 1024, 5).unwrap_err();
        assert!(format!("{e}").contains("ends early"), "{e}");
    }
}
