# VibeTree: Architecture Recommendation (Claude)

*Independent senior-engineer recommendation. Written 2026-10-24. Crate versions were checked against the crates.io API and npm registry on that date. API claims cite Microsoft Learn. Anything not verified this session is marked **[unverified]** and is something to measure in a spike.*

---

## 0. Decisions at a glance

| Area | Pick | One-line reason |
|---|---|---|
| NTFS scan | **Own raw `$MFT` reader** (sequential volume reads, parallel record parse), with `FSCTL_QUERY_FILE_LAYOUT` as a Phase-0 challenger | It is the only path that yields names, parents, logical size, allocated size, hard links, ADS, compression, sparse, WOF and cloud state in one sequential pass. Existing crates make good test oracles but are not production-grade |
| Fallback scan | **Own work-stealing directory walker** on `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)` | Gives `AllocationSize`, a 128-bit file ID and `ReparsePointTag` per entry with no extra syscall. `FindFirstFileExW` cannot give allocation size |
| Incremental | **USN journal** (`FSCTL_READ_USN_JOURNAL`), with the cursor stored in each snapshot | Repairs drift during a scan, gives fast reopen, and drives live updates while elevated |
| Model | **SoA arena, `u32` node IDs, CSR children, interned names, hot/cold column split** | About 28 B/node hot plus the name table. Cold columns are memory-mapped |
| Snapshot | **Custom columnar file** (raw POD columns, optional zstd frames) plus a **SQLite catalog** | Loads at memcpy/mmap speed with an explicit version header. SQLite holds the index, quarantine ledger and schedules |
| UI | **Tauri 2 (2.12.5) + Svelte 5 + hand-written WebGL2 treemap** | Highest achievable polish, mature Windows integration (WebView2, Mica, Snap Layouts), and binary IPC for windowed data. Core and UI share a process |
| Privilege | **Unelevated UI + on-demand elevated broker** (UAC once per session), narrow verb API over a locked-down pipe. **No service in v1** | Least standing privilege. Read-only browsing never prompts |
| Delete safety | Recycle Bin (`IFileOperation`) for user files, **same-volume quarantine with a 7-day undo** where the bin cannot be used, OS tools for system stores, mandatory dry-run plan, restore point before driver/uninstall batches | Every destructive path is reversible or is delegated to the component that owns it |
| Distribution | **Per-machine NSIS** via the Tauri bundler, **tauri-plugin-updater**, **Azure Artifact Signing**. MSI as a secondary IT artifact. Microsoft Store Win32 listing as a second channel | Per-machine install is required by the security model. Velopack and MSIX are rejected for v1 |
| Build order | **Phase 0 = scan-engine bakeoff on a real 10M+ file volume.** Phase 1 = UI throughput spike on a synthetic 20M model. Phase 2 = broker hardening | Highest technical risk first, then highest product risk |

---

## 1. Scan engine

### 1.1 The three candidate NTFS paths

**A. `FSCTL_ENUM_USN_DATA`** (what Everything-style indexers use for names).
It enumerates MFT records as `USN_RECORD`s on an NTFS volume handle (`\\.\X:`) and is not supported over SMB ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_enum_usn_data)). The records contain name, file reference, parent reference and attributes. **They contain no file sizes.** That makes it a tree-shape source only. You would then need a size per file: one `GetFileInformationByHandleEx` per file (20M opens), or a second MFT pass anyway. **Rejected as the primary engine.** It is still useful as a fast "names only" pre-pass for search-as-you-type during the first seconds of a scan.

**B. Raw `$MFT` parse through the volume handle** (what WizTree does).
WizTree reads the MFT directly, needs elevation, and since 4.20 uses the Windows API by default for *folder* scans. MFT mode is reserved for whole drives or very large folders ([diskanalyzer.com](https://diskanalyzer.com/); the 4.20 detail comes from a changelog mirror found via search and was not re-verified). Read the boot sector to find the `$MFT` location. Parse record 0 to get the `$MFT` data runs, because the MFT itself can be fragmented. Read `$MFT:$BITMAP` to skip free records. Then stream the extents with large unbuffered overlapped reads (4–16 MiB, 2–4 in flight), apply update-sequence fixups, and parse records in parallel. Records are independent, so this is embarrassingly parallel apart from attribute-list merging. One pass yields:
- every `$FILE_NAME` (each hard link with its own parent, plus namespace flags to drop DOS 8.3 duplicates)
- `$STANDARD_INFORMATION` (times, attributes, `security_id` → owner via `$Secure:$SDS`)
- every `$DATA` attribute: unnamed means the file, named means an ADS. Each has real size, allocated size and, for compressed or sparse data, the compressed-size field
- `$REPARSE_POINT` tag (cloud placeholder, WOF, symlink, junction, dedup)
- `$ATTRIBUTE_LIST` (extension records). These are mandatory for heavily hard-linked files (WinSxS) and for very fragmented large files (VHDX, ML checkpoints).

**C. `FSCTL_QUERY_FILE_LAYOUT`** (Windows 8.1 Update+, NTFS only, **not ReFS**). It enumerates the volume in repeated calls until `STATUS_END_OF_FILE`, controlled by `QUERY_FILE_LAYOUT_INCLUDE_NAMES | INCLUDE_STREAMS | INCLUDE_EXTRA_INFO` ([FSCTL](https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/fsctl-query-file-layout), [input struct](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_query_file_layout_input)). Each `STREAM_LAYOUT_ENTRY` carries `AllocationSize` and `EndOfFile` ([windows-rs docs](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/System/Ioctl/struct.STREAM_LAYOUT_ENTRY.html), [output struct](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_query_file_layout_output)). File-reference-range filtering (`FILE_REFERENCE_RANGE`, Windows 10 1809+) allows the spike to try parallel enumeration by FRN range. Its appeal is that the **kernel** resolves attribute lists, compression and sparse allocation, so we would not maintain an NTFS parser. Its unknowns are throughput against raw sequential reads, whether every name entry carries a parent reference (I believe `FILE_LAYOUT_NAME_ENTRY.ParentFileReferenceNumber` exists **[unverified]**), and its access requirements. Opening a volume handle for read effectively requires elevation in practice **[unverified for this FSCTL specifically]**.

### 1.2 Recommendation

**Build B (own raw-MFT reader) as the production engine, and run C against it in Phase 0.** If C reaches at least 80% of B's throughput and passes the same correctness oracles, switch to C and delete a few thousand lines of parser. Less code that you own is worth 20% of speed. I expect B to win on throughput because it is one large sequential read with the parse fanned out over all cores. C is a kernel-side enumeration that returns variable-length entries in user-sized buffers.

**Why not use an existing crate as the production parser** (versions as of 2026-10-24):

| Crate | Version / last release | Verdict |
|---|---|---|
| [`ntfs`](https://crates.io/crates/ntfs) (Colin Finck) | 0.4.0, 2023-06-13 | Clean general NTFS reader, but stale and designed for file-level access, not bulk MFT streaming. Oracle only |
| [`mft`](https://crates.io/crates/mft) (omerbenamram) | 0.7.0, 2025-12-23 | Forensics-oriented full-fidelity parse. Too heavy per record for 20M records. Oracle |
| [`ntfs-mft`](https://crates.io/crates/ntfs-mft) (wangfu91) | 0.1.0, 2026-10-11 | Brand new (15 downloads). Parallel scan, exposes names, sizes, hard links, ADS. Its own README limits attribute-list enrichment to **one level and resident lists**. That is a correctness hole for WinSxS and fragmented giants ([README](https://github.com/wangfu91/ntfs-mft)). Best fork candidate and a reference |
| [`ntfs-reader`](https://crates.io/crates/ntfs-reader) (kikijiki) | 0.6.0, 2026-10-01 | Live and maintained. Reads MFT and USN. Full `Mft::new` keeps about 1 KiB per file in memory, which would be 20 GB at 20M files. Has a low-memory `MftScan` mode. No allocated-size field documented ([repo](https://github.com/kikijiki/ntfs-reader)). Oracle |
| [`usn-journal-rs`](https://crates.io/crates/usn-journal-rs) (wangfu91) | 0.5.0, 2026-10-13 | Safe iterators over `USN_RECORD_V2/V3` and `FSCTL_ENUM_USN_DATA`, MIT ([README](https://github.com/wangfu91/usn-journal-rs)). **Usable directly** for journal tailing, or vendor it. It is small |

**Roll your own MFT reader (about 2–4k LOC), with `#![forbid(unsafe_code)]` in the parser module**. The I/O layer needs `unsafe` for Win32 calls, but the parser does not. Fuzz it with [`cargo-fuzz`](https://crates.io/crates/cargo-fuzz) 0.13.2 and [`arbitrary`](https://crates.io/crates/arbitrary) 1.5.0. It parses attacker-influenced on-disk bytes, potentially from an untrusted USB drive, inside an elevated process (see §4). Use `ntfs-mft`, `ntfs-reader` and `mft` as **differential oracles** in CI against VHDX test volumes.

### 1.3 Size semantics: explicit policies

These must be decided once, documented in the UI, and tested.

| Case | Policy |
|---|---|
| **Logical vs on-disk** | Store both. "Size" means the unnamed `$DATA` real size plus named-stream sizes. "On disk" means the allocated size, or the compressed size when the attribute is compressed or sparse. The default sort column is user-selectable and remembered |
| **Hard links** | Count each file **once**. Attribute it to the first Win32 or Win32+DOS `$FILE_NAME` in record order. Other links appear as entries with a link badge and zero contributed size. Add a toggle, "count in every location" (TreeSize-style). In the **WinSxS** card, show DISM's own "actual size" (from `/AnalyzeComponentStore`), because most of WinSxS is hard-linked into `System32` and naive sums mislead ([MS Learn: WinSxS cleanup](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/clean-up-the-winsxs-folder)) |
| **ADS** | Add to the owning file's size and allocation. Keep a per-file "ADS bytes" side value for the details pane. `Zone.Identifier` is noise, but some backup and thumbnail tools write large ADS |
| **Compressed / sparse** | Logical = real size. On-disk = compressed-size field |
| **WOF / CompactOS** (`IO_REPARSE_TAG_WOF`) | The unnamed `$DATA` is sparse with roughly zero allocation, and the real bytes live in the named stream `WofCompressedData`. On-disk = that stream's allocation. Otherwise compacted system files read as 0 bytes on disk |
| **Cloud placeholders** (OneDrive etc.) | Detect via reparse tag or `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` / `RECALL_ON_OPEN` / `OFFLINE` ([attribute constants](https://learn.microsoft.com/en-us/windows/win32/fileio/file-attribute-constants)). Logical size = what the user sees in Explorer. On-disk ≈ 0 when dehydrated. Show an "online-only" badge. **Never open placeholder data** (see §5) |
| **Directory overhead** | `$INDEX_ALLOCATION` of large directories is real disk usage. Count it as the directory's own on-disk bytes. A folder with 500k entries can have tens of MB of index |
| **Reparse points / junctions** | Do not traverse in the walker. In MFT mode the tree is built from parent references, so junctions are naturally not followed. Show them as leaf entries |
| **Live volume, not a snapshot** | Record `NextUsn` via `FSCTL_QUERY_USN_JOURNAL` **before** the read. After the scan, replay `FSCTL_READ_USN_JOURNAL` from that USN and re-read the affected records via `FSCTL_GET_NTFS_FILE_RECORD` ([read journal](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_read_usn_journal), [get record](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_get_ntfs_file_record)). `ntfs-mft` itself warns that live scans are not atomic |

### 1.4 Fallback walker (non-NTFS, ReFS, exFAT, SMB/UNC, non-admin, single folder)

- **Primitive:** `GetFileInformationByHandleEx(dir, FileIdExtdDirectoryInfo)` with a 64–256 KiB buffer. `FILE_ID_EXTD_DIR_INFO` returns `EndOfFile`, `AllocationSize`, attributes, `ReparsePointTag` and a 128-bit `FileId` ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_extd_dir_info)). `FILE_FULL_DIR_INFO` also has `AllocationSize`, needs no special access rights, and is the fallback where the extended class is unsupported ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_full_dir_info)). `WIN32_FIND_DATAW` has **no allocation size**, so `FindFirstFileExW` (even with `FIND_FIRST_EX_LARGE_FETCH`) cannot drive an "on disk" column ([FindFirstFileExW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-findfirstfileexw)). `NtQueryDirectoryFile` is the same thing one layer lower, so it gives no material gain.
- **Concurrency:** per-scan work-stealing deques ([`crossbeam-deque`](https://crates.io/crates/crossbeam-deque) 0.8.8), one task per directory. The work is I/O-latency bound, so oversubscribe: about 2× cores on local NVMe, 1–2 on HDD (seek-bound, so more threads hurt), and 16–64 on SMB, where per-request RTT dominates. The value is configurable per target and auto-tuned by measuring entries/s over the first second.
- **Why not `jwalk`:** [`jwalk`](https://crates.io/crates/jwalk) 0.9.0 (2026-08-05) is a good design reference for parallel ordered walking. It surfaces `std::fs` metadata, though, which has no allocated size, and it would cost an extra call per file for the file ID **[unverified detail: check whether 0.9 exposes raw dir-info]**. Our walker is about 500 LOC.
- **Hard links in the walker:** dedupe by 128-bit `FileId` only for entries whose attributes or link count suggest it. Link count is not in dir-info, so either keep a `HashSet<FileId>` for all files on the volume (about 20 B × N) or accept double counting on non-NTFS. Default: dedupe on NTFS and ReFS, skip on SMB/FAT.
- **Owner** in the walker means one `GetSecurityInfo` per file, which is expensive. Make "by owner" an optional second pass in walker mode. In MFT mode it is free via `security_id`.

### 1.5 USN journal

- Persist `(volume serial, UsnJournalID, NextUsn)` in every snapshot. On reopen: if the journal ID matches and `NextUsn` has not been truncated past, replay deltas (seconds instead of a rescan). Otherwise do a full rescan.
- While the broker is alive, tail the journal (block on `FSCTL_READ_USN_JOURNAL` with `BytesToWaitFor`), batch for 250 ms, apply to the model, and re-aggregate along ancestor paths.
- Live updates stop when the broker exits. That is a deliberate v1 tradeoff (§4).

**What would change my mind (scan):** if `FSCTL_QUERY_FILE_LAYOUT` reaches ≥80% of raw-MFT throughput with correct totals, ship C. If `ntfs-mft` gains full attribute-list support and benchmarks within 10% of ours, depend on it instead of owning a parser.

---

## 2. Data model and memory

### 2.1 Layout

All nodes (files and directories) live in one ID space, `u32` (max 4.29B). Struct-of-arrays, with columns split into **hot** (resident) and **cold** (memory-mapped from the snapshot file, paged in on demand).

| Column | Type | Bytes | Hot/Cold | Note |
|---|---|---:|---|---|
| `parent` | u32 | 4 | hot | |
| `name` | u32 | 4 | hot | ID into the interned name table |
| `size` | u64 | 8 | hot | logical, including ADS |
| `alloc` | u64 | 8 | hot | on-disk |
| `ext` | u16 | 2 | hot | interned lowercase extension. Drives "by extension" with zero string work |
| `flags` | u16 | 2 | hot | dir, hidden, system, compressed, sparse, WOF, cloud-dehydrated, reparse, hardlink-secondary, has-ADS, … |
| **hot subtotal** | | **28** | | |
| `mtime`, `ctime` | u32 ×2 | 8 | cold | seconds since 2000-01-01 (good to 2136) |
| `atime` | u32 | 4 | cold, optional | often meaningless (last-access updates are commonly disabled) |
| `owner` | u16 | 2 | cold | ID into the SID table |
| `frn` | u64 | 8 | cold | NTFS only (USN mapping, rename detection) |

**Directory table** (about 5–15% of nodes): `node u32, first_child u32, child_count u32, total_size u64, total_alloc u64, file_count u32, dir_count u32` = 36 B.

**Children in CSR form:** after the scan, assign IDs so that each directory's children are contiguous. Use one parallel sort of `(parent, name_key)` and a renumbering pass, so children are also **pre-sorted by name**. Sort-by-size views are computed lazily per expanded directory and cached.

**Names:** one big UTF-8 byte buffer plus `(offset u32, len u16)` per unique name, deduplicated through a [`hashbrown`](https://crates.io/crates/hashbrown) 0.17.1 table during the scan. Dev trees repeat names heavily (`index.js`, `package.json`, `__init__.py`, `LICENSE`). Keep the original UTF-16 only when lossy conversion would occur (unpaired surrogates exist on NTFS). Store those in a small side table.

**FRN → node:** a dense `Vec<u32>` indexed by MFT record number, not a hash map. MFT record numbers are dense, so about 4 B × MFT record count.

### 2.2 Arithmetic at 20M nodes (estimate; Phase 0 measures it)

- Hot columns: 20M × 28 B = **560 MB**
- Directory table: about 2M × 36 B = **72 MB**
- Name table: assuming 40% unique names, average 18 B, and about 14 B of index and hash overhead, 8M × 32 B ≈ **256 MB**. This is the most uncertain number. node_modules-heavy disks intern far better
- FRN map: about 25M × 4 B = **100 MB**
- **Resident ≈ 1.0 GB at 20M files, ≈ 250 MB at 5M.** Cold columns (about 22 B/node, 440 MB at 20M) are memory-mapped and only paged in when an age, owner or USN feature touches them.

**Target budget: ≤ 52 B/node resident, all-in.** If Phase 0 shows more, the first levers are: `alloc` as a u32 cluster count plus an exception map (about −4 B), and names as front-coded per directory (about −30% of the name table).

### 2.3 Aggregation

- IDs are assigned so that `parent < child` (BFS order during renumbering). A full aggregate is then a single **reverse linear sweep** adding each node's totals into its parent: cache-friendly and about 20M adds. Parallelize by depth level if profiling demands it. It will not at this size.
- **Incremental:** a USN change to node *n* with delta *d* walks the ancestors and adds *d*: O(depth), about 10–30 steps. Directory creation or deletion appends nodes to an **overflow segment** (IDs beyond the CSR range, with children in a side `Vec`). A background compaction re-runs the CSR build when the overflow exceeds about 2% of the model.

### 2.4 Snapshot format

- **`.vts` (VibeTree snapshot):** a fixed header (magic, format version, volume serial and FS type, USN journal ID and next USN, root path, scan engine, timestamps), then a column directory, then each column as an 8-byte-aligned little-endian POD array ([`bytemuck`](https://crates.io/crates/bytemuck) 1.25.2 casts). Two encodings share the layout:
  - **Live cache:** uncompressed, opened with [`memmap2`](https://crates.io/crates/memmap2) 0.9.12. Reopening the last scan is an mmap plus USN replay, typically under 1 s.
  - **History archive:** each column split into 1 MiB frames compressed with [`zstd`](https://crates.io/crates/zstd) 0.14.3. Size/alloc/time columns delta-compress well.
- **Why not rkyv** ([`rkyv`](https://crates.io/crates/rkyv) 0.8.18): our data is already flat POD columns, so rkyv's zero-copy graph machinery adds nothing, and its archived-type layout couples the file format to Rust type definitions. With a hand format, versioning means "add a column and bump the minor version, and old readers skip unknown column IDs." That is simple and auditable.
- **Why not SQLite for the tree:** 20M-row inserts with indexes are tens of seconds, and range queries are slower than array indexing. **SQLite ([`rusqlite`](https://crates.io/crates/rusqlite) 0.41.0) is used for the catalog:** a snapshot index (path, volume, time, totals, top-level folder sums for instant history charts), the quarantine ledger, schedules, cleanup history and settings.
- **Compare:** merge-join two trees directory by directory. Children are name-sorted in both, so this is O(n) with no hashing. On NTFS, use FRN plus sequence to detect renames and moves, so they show as "moved" rather than "deleted + added".

### 2.5 How the UI queries the model

The UI never holds the tree. The Rust core answers **viewport queries** and returns packed binary buffers:

- **Tree / table:** the core keeps a flattened "visible rows" `Vec<u32>` for the current expand state, spliced on expand/collapse. `rows(start, count, sort)` returns about 100 rows × about 64 B ≈ 6 KB. Scrolling 1M rows means fetching windows of rows, not shipping 1M rows.
- **Treemap:** squarified layout (Bruls et al.) **computed in Rust** for the focused root. Recursion stops when a rect falls below about 3×3 px or a depth cap. The output is packed `f32 x,y,w,h` + `u32 node` + `u8 depth/color` (about 24 B), so 50k rects is about 1.2 MB, sent once per layout (zoom, resize or data change), not per frame. Hover hit-testing happens in JS against the same buffer.
- **Top-N files:** a parallel bounded heap over the `size` column (20M u64 in about 10–20 ms on 8 cores), cached per model version.
- **Charts:** by extension, age, owner and attribute are single passes over hot or cold columns. Each produces at most a few hundred buckets.
- **Search:** a parallel scan over the name table (match unique names once, then map to nodes) with filters on columns. This is a brute-force scan with no index. At 20M nodes it should finish in tens to low hundreds of ms on 8 cores, which is fine for v1 **[measure]**.

**What would change my mind (model):** if Phase 0 shows resident cost above 70 B/node on real disks, move names to per-directory front-coding first, then consider cold-izing `alloc`.

---

## 3. UI stack

### 3.1 Options, scored against this app

The hard UI requirements are a **virtualized tree/table** with 1M+ logical rows, a **50k-rect treemap at 60 fps** with hover and zoom, **charts**, a **polished, non-generic look**, Windows-native chrome (Mica, Snap Layouts, dark mode, per-monitor DPI), and **accessibility** (UIA).

| Option | Status (2026-10-24) | Polish ceiling | Native chrome | Heavy views | A11y | Velocity | Verdict |
|---|---|---|---|---|---|---|---|
| **Tauri 2 + Svelte 5** | [`tauri`](https://crates.io/crates/tauri) 2.12.5 (2026-10-21), [`wry`](https://crates.io/crates/wry) 0.57.1, `svelte` 5.57.2 | Highest. Full CSS typography, motion and vector, plus WebGL | Mica via [`window-vibrancy`](https://crates.io/crates/window-vibrancy) 0.8.1 (Windows 11 only) and the Tauri `Effect` enum ([Tauri window API](https://v2.tauri.app/reference/javascript/api/namespacewindow/)). Custom titlebar with Snap Layouts via [`tauri-plugin-frame`](https://github.com/clarifei/tauri-plugin-frame) 1.1.8 | WebGL2 treemap is trivial. Windowed DOM tree with about 60 visible rows is easy | Chromium UIA is mature. You own ARIA on custom widgets | High. Two languages, but the best tooling | **Pick** |
| **gpui (Zed) + gpui-component** | [`gpui-pre`](https://crates.io/crates/gpui-pre) 0.3.9 (2026-10-12, about 253k recent downloads), [`gpui-component`](https://crates.io/crates/gpui-component) 0.8.0 (2026-10-19). Zed ships on Windows | High, GPU-native and very fast | Custom drawn. Mica and Snap Layouts are yours to wire | Excellent: GPU rects and lists are its home turf | **[unverified]** I found no evidence of a UIA/AccessKit bridge, and a 2024 W3C thread flagged GPU-drawn editors like Zed ([W3C list](https://lists.w3.org/Archives/Public/public-rqtf/2024Mar/0022.html)) | Medium. Snapshot-published crates ("gpui-pre"), thin docs, API churn | **Runner-up** |
| **egui / eframe** | [`egui`](https://crates.io/crates/egui) 0.37.0 (2026-10-15), [`accesskit`](https://crates.io/crates/accesskit) 0.25.1 | Medium. Restyleable, but reads as "egui" without heavy custom painting. Immediate mode fights rich animation | No Mica. Custom frame is possible | Very good (painter API) | Via AccessKit | Very high | Best for an internal tool, wrong for "no slop" |
| **Slint** | [`slint`](https://crates.io/crates/slint) 1.18.1 (2026-09-21). Royalty-free license allows proprietary non-embedded apps ([pricing](https://slint.dev/pricing)) | Medium-high. Declarative `.slint` and a Fluent style | Partial | A 50k-rect treemap needs a custom renderer into an image buffer. Lists are OK | Has an accessibility layer | Medium | Viable. The treemap and chart work is the friction |
| **Iced** | [`iced`](https://crates.io/crates/iced) 0.14.0, last release 2025-12-07 | Medium | Minimal | Canvas is OK | Weak historically | Medium | Release cadence too slow to bet on |
| **Floem / Xilem** | [`floem`](https://crates.io/crates/floem) 0.2.0 (2024-11); [`xilem`](https://crates.io/crates/xilem) 0.4.0 (2025-10, about 2.5k recent downloads) | — | — | — | — | — | Stale or experimental. Out |
| **WinUI 3 from Rust (`windows-reactor`)** | [`windows-reactor`](https://crates.io/crates/windows-reactor) 0.100.0 (2026-09-03, about 5k downloads). Listed in the windows-rs README as "Declarative UI library backed by WinUI 3" with no stated stability ([windows-rs](https://github.com/microsoft/windows-rs)) | Native Fluent | Native | WinUI lists are fine. The treemap needs Win2D/Composition interop | Native UIA | Low today (first release) | **The future native path. Revisit in 6–12 months** |
| **C# WinUI 3 / WPF shell + Rust core** | Windows App SDK current stable **[unverified: sources disagree between 2.2 and 2.5]** | Native | Native | Good | Native | Medium. Two runtimes, FFI marshaling, App SDK runtime deployment | Violates "primarily Rust". Only if native look beats everything |

### 3.2 Why Tauri 2 + Svelte 5 wins here

1. **The polish requirement is the deciding factor.** "Beautiful, non-generic" requires typographic control, motion, layered compositing, custom data viz and fast design iteration. The web platform is the strongest medium for this, and a designer can contribute directly. Every pure-Rust toolkit makes custom visual design a programming task.
2. **The architecture removes the usual Tauri objection (IPC).** The Rust core and model live in the same process as the WebView2 *host*. The renderer that runs the Svelte code is a separate `msedgewebview2.exe` process, so every `invoke` is a cross-process message. The model never crosses that boundary, though. Only viewport-sized payloads go to JS. Tauri 2 supports raw binary returns via `tauri::ipc::Response` and ordered streaming via `ipc::Channel`, and explicitly recommends them over JSON for large data ([Calling Rust](https://v2.tauri.app/develop/calling-rust/)). At about 6 KB per tree window and about 1.2 MB per treemap layout, IPC cost is bounded by payload size and is not the bottleneck. **[Target: viewport fetch p95 < 4 ms, measured in Phase 1.]**
3. **The elevated broker hop exists regardless of UI choice** (§4). A pure-Rust UI removes only the renderer hop, not that one.
4. **Heavy views are within easy reach:** a hand-written **WebGL2 instanced-quad** treemap with a cushion-shading fragment shader (about 400 LOC, no PixiJS needed) draws 50k rects in well under a frame. The real cost is **labels**. Render them on a Canvas2D overlay only for rects above about 80×18 px, with text measurement cached per name ID. The tree is a fixed-row-height virtual list. `@tanstack/virtual-core` 3.19.7 is fine, though about 80 lines of custom code is simpler with fixed rows.
5. **Svelte 5 over React or Solid:** fine-grained runes reactivity with no VDOM re-render discipline to police, a compiled small runtime, and first-class transitions for polish. Solid 1.9.17 is an equally valid pick on technical grounds. React 19.3.1 brings the largest ecosystem, which we mostly do not need, and the most re-render pitfalls for a data-dense UI. Build with Vite 8.3.5.
6. **Charts:** hand-drawn SVG/Canvas for the signature visuals (extension sunburst, age histogram), so they don't look like a chart library. `uplot` 1.6.32 for snapshot-history time series. Skip ECharts (6.1.0); it brings a generic look and weight.
7. **Distribution fit:** the bundler outputs NSIS and MSI, and the updater is first-party (§6). WebView2 ships in Windows 10 (April 2018+) and Windows 11, so the default bootstrapper mode adds 0 MB ([Windows installer docs](https://v2.tauri.app/distribute/windows-installer/)).
8. **Binary size:** the web engine is OS-provided, so the Tauri payload is our Rust code plus the bundled UI assets. gpui, egui and Slint statically link their own renderer stack (wgpu/skia/femtovg plus text shaping), so their binaries are larger, while Tauri's runtime memory is higher. Neither is decisive at this app's scale **[measure actual installer and exe sizes in Phase 1]**.

**Costs I accept:** WebView2 process memory (estimate 100–200 MB baseline **[unverified, measure]**), two languages, and the need to hand-build ARIA for the custom tree grid (`role="treegrid"`) and treemap (offscreen list mirror for screen readers).

### 3.3 What would change my mind (UI), as Phase 1 numbers

- Viewport fetch p95 > 8 ms, or treemap frame time > 12 ms on mid-range integrated graphics with a scan streaming in → prototype **gpui + gpui-component** (3-day timebox) and switch if it hits the targets.
- WebView2 adds > 250 MB RSS over the core in steady state → gpui.
- `windows-reactor` reaches a documented stable release with a virtualized list and Composition/Win2D canvas interop → reconsider pure-Rust WinUI 3 for v2. Native Fluent with no JS would then be the better product.
- The owner decides one language (Rust only) matters more than design velocity → gpui.

---

## 4. Privilege model

### 4.1 Pick: unelevated UI + on-demand elevated broker, no service in v1

- **`VibeTree.exe` (asInvoker)** hosts the UI, the core model, analysis, exports, and walker scans of anything the user can read. **Browsing never prompts.**
- **`vibetree-broker.exe` (requireAdministrator)** is launched only when needed (MFT scan, USN tail, protected deletes, DISM, pnputil, uninstalls, restore points) via `ShellExecuteExW(verb="runas")`. That means **one UAC prompt per session**, and the UI says why beforehand ("Fast scan reads the drive index directly and needs administrator access"). It exits when the parent exits: it waits on the parent process handle.
- **Why not elevate the whole app:** an elevated WebView2 host renders arbitrary-ish content (file names) with admin rights. Drag-and-drop from unelevated Explorer is blocked (UIPI), and every launch prompts.
- **Why not a Windows service (v1):** a standing SYSTEM listener is permanent attack surface, its install and update are heavier, and it is the first thing AV heuristics scrutinize. Everything ships a service precisely to read USN without UAC **[general knowledge, not re-verified]**. That is the v2 option if "live updates without a prompt" becomes a top request.

### 4.2 Be honest about the boundary

UAC is not a security boundary. Any medium-integrity process of the same user can already do a lot. Our job is **not to create a new elevation-of-privilege primitive**, which is what a careless broker would be.

### 4.3 Broker hardening (must-haves)

1. **Pipe:** `CreateNamedPipeW` with a random GUID name, `FILE_FLAG_FIRST_PIPE_INSTANCE`, `nMaxInstances = 1` and `PIPE_REJECT_REMOTE_CLIENTS`, plus a DACL granting only the interactive user's SID and SYSTEM. **First connection wins.** The pipe is never re-listened.
2. **Client verification:** `GetNamedPipeClientProcessId` ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientprocessid)) must equal the parent PID passed at launch. `QueryFullProcessImageNameW` must equal `%ProgramFiles%\VibeTree\VibeTree.exe`, which is admin-write-only. Optionally `WinVerifyTrust` the same publisher. **This is why install must be per-machine** (§6). With a per-user install, any user-mode malware could swap the UI exe.
3. **Verb API, not capability API.** The broker re-derives every dangerous argument itself:
   - `ScanVolume(volume_guid)` returns parsed compact records (below), **never raw sector reads**. Arbitrary raw reads would let a medium process read SAM or any ACL-protected file.
   - `Delete(items: [{path, expected_file_id}], mode)` (see 4.4).
   - `ComponentCleanup{reset_base: bool}` runs a fixed DISM command line.
   - `DeleteDriver{oem_inf: "oemNN.inf"}` is regex-validated and run without `/force`.
   - `Uninstall{registry_key_id}`: the **broker reads `UninstallString`/`QuietUninstallString` from HKLM itself**. It never accepts a command line from the client.
   - `CreateRestorePoint{description}`.
4. **Data path for scans:** the broker parses the MFT (parser in safe Rust, fuzzed) and writes compact records into a **shared-memory ring** (`CreateFileMapping`). The section handle is **duplicated into the UI process** (`DuplicateHandle`), so there is no named object to squat. No file contents ever cross, and resident `$DATA` is never copied out.
5. Serialization: a versioned enum per message, encoded with [`postcard`](https://crates.io/crates/postcard) 1.1.3, with length-prefixed frames and a max frame size. Write the pipe layer directly on `windows`/`windows-sys` (about 200 LOC) rather than [`interprocess`](https://crates.io/crates/interprocess) 2.4.7, because we need exact control of the security attributes and flags above.

### 4.4 Elevated delete without the junction-swap EoP

The classic broker bug is: the user asks to delete `C:\Users\me\junk\x`, an attacker swaps `junk` for a junction to `C:\Windows\System32`, and the elevated process deletes the wrong file. Mitigations:
- Open each target with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` and `DELETE` access. Walk every path component and refuse reparse points in the path, except at well-known system junctions we canonicalize first.
- Compare the opened handle's file ID to the `expected_file_id` from the scan. On mismatch, refuse.
- Delete **by handle**: `SetFileInformationByHandle(FileDispositionInfoEx, FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS)` ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_disposition_info_ex)). Quarantine moves use `FileRenameInfoEx` on the same handle.
- Recursive deletes never follow reparse points. They delete the link, not the target.
- A hard-coded protected-path denylist in the broker (not the UI) covers `\Windows` (except via the DISM/pnputil verbs), `\Program Files*` (except via uninstall), `\ProgramData\Microsoft`, `System Volume Information`, `pagefile.sys`, `hiberfil.sys`, `swapfile.sys` and user profile roots.

### 4.5 Scheduled scans

Use a Task Scheduler task with **"Run with highest privileges"** that runs `vibetree-cli.exe scan … --save`. Create it once (UAC) when the user enables scheduling. This is safe **only** because the CLI lives in admin-write-only Program Files. That is another reason per-machine install is non-negotiable.

**What would change my mind (privilege):** if user research shows that "live tree without UAC" is the core value (Everything-style always-on), ship an optional, off-by-default **read-only** service (USN tail + MFT scan only, no delete verbs) in v2.

---

## 5. Safety model for destructive operations

### 5.1 Principles

1. **Plan → review → execute.** Every destructive feature (manual delete, cleanup category, duplicate removal, uninstall batch) first builds a `Plan` (a list of actions, bytes, risk tier and reversibility) that the UI renders. **Dry run is the plan itself.** The CLI defaults to `--dry-run` for destructive commands and requires `--execute`.
2. **Every action is reversible or delegated to the component that owns it.**
3. **Risk tiers drive UX friction:**

| Tier | Examples | Default UX |
|---|---|---|
| **Safe** (regenerable, no side effects) | Temp, browser caches, `npm`/`pip`/`cargo` registry caches, thumbnail cache, crash dumps | Pre-checked. One confirm. Goes to the Recycle Bin or quarantine |
| **Moderate** (regenerable at a cost) | `node_modules`, `.venv`, `target/`, Docker images, ML model caches (HF hub), `SoftwareDistribution\Download` | Unchecked by default. Shows "cost to regenerate". Quarantined |
| **Expert** (system state) | WinSxS `/ResetBase`, old drivers, `Windows.old`, uninstalls, hibernation file | Hidden behind an "Advanced" toggle. Restore point created. Typed confirmation for batches |

### 5.2 Mechanisms

- **Recycle Bin:** `IFileOperation` with `FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO`, run in the **unelevated** UI for user-owned files ([IFileOperation](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperation)). It gives Explorer-native undo and progress. The [`trash`](https://crates.io/crates/trash) 5.2.9 crate is an option, but direct `IFileOperation` gives finer control and per-item results.
- **Quarantine** is used when the Recycle Bin cannot be: network shares, removable drives, items larger than the bin quota, and elevated system-location deletes. Each volume gets an admin-owned hidden `\.vibetree-quarantine\<batch-id>\`. Moves are **same-volume renames** (metadata-only and instant even for 50 GB). The SQLite ledger records original path, file ID, size, attributes and the security descriptor. The **undo window defaults to 7 days**, after which a purge runs on next launch or from the scheduled task. Never quarantine across volumes. If the target volume has no room for metadata, fall back to permanent delete with an explicit extra confirmation.
- **System stores go through their owning tools only:**
  - WinSxS: `DISM /Online /Cleanup-Image /StartComponentCleanup`. `/ResetBase` is Expert tier because it makes installed updates permanent ([MS Learn](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/clean-up-the-winsxs-folder)). Size estimates come from `/AnalyzeComponentStore`.
  - DriverStore: list via `pnputil /enum-drivers`, compute "superseded" (same provider and hardware ID, older version, not in use), delete with `pnputil /delete-driver oemNN.inf` **without `/force`** so Windows refuses drivers that are in use ([pnputil syntax](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/pnputil-command-syntax)).
  - `Windows.old` and `SoftwareDistribution`: drive the built-in Disk Cleanup handlers (`cleanmgr` VolumeCaches "Previous Windows installation(s)" and "Windows Update Cleanup") rather than hand-rolled takeown + delete **[verify handler invocation in Phase 6]**.
  - Docker/WSL `.vhdx`: never delete. Offer compaction (`wsl --shutdown` then `Optimize-VHD` where Hyper-V is present, else `diskpart compact vdisk`) and link to `docker system prune`. Show the reclaimable estimate (allocated minus used-in-guest is unknown, so label it as such).
  - Dev caches: prefer the tool's own command where one exists (`npm cache clean --force`, `pip cache purge`, `cargo` cache cleanup). Fall back to quarantine.
- **Restore points:** before driver or uninstall batches, call `SRSetRestorePointW` with `BEGIN_SYSTEM_CHANGE`/`END_SYSTEM_CHANGE`, loaded dynamically as the docs require. **Windows silently skips creating a point if one was created in the last 24 hours** and still returns success ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/srrestoreptapi/nf-srrestoreptapi-srsetrestorepointw)). VibeTree must **detect this** (compare the returned sequence number with the latest existing point) and tell the user "Using restore point from 3 h ago". It must **not** silently write `SystemRestorePointCreationFrequency`, because that is a persistent system setting change. If System Restore is disabled, say so and require an extra confirmation.

### 5.3 Two gotchas that must be designed in from day one

1. **Deleting a dehydrated OneDrive (cloud-files) placeholder deletes the cloud copy** once sync runs. For cloud files, the primary action is **"Free up space" (dehydrate)** via `CfDehydratePlaceholder` ([MS Learn](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfdehydrateplaceholder)), not delete. Delete stays available behind an explicit warning.
2. **Reading a placeholder hydrates it** (downloads it). The duplicate finder, content search and any hashing must **skip** files with `RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN` or `OFFLINE`, or with a cloud reparse tag. A duplicate scan must never trigger a 500 GB OneDrive download.

### 5.4 Duplicate finder pipeline (for completeness)

Group by size from the model (free) → drop hard-link secondaries and placeholders → hash the first and last 64 KiB with xxh3-128 ([`xxhash-rust`](https://crates.io/crates/xxhash-rust) 0.8.19) → full [`blake3`](https://crates.io/crates/blake3) 1.8.7 on survivors. On HDDs, order reads by first LCN (known from MFT data runs) and use 1–2 threads. On NVMe, use 8–16. Keep a hash cache keyed by `(file_id, size, mtime)` in SQLite so re-runs are incremental. Removal options: recycle, quarantine, or **replace with a hard link** (same volume only, Expert tier).

### 5.5 Uninstaller specifics

- Enumerate HKLM and HKCU `…\Uninstall` in both registry views (with [`windows-registry`](https://crates.io/crates/windows-registry) 0.100.0), filtering `SystemComponent=1`, `ParentKeyName` and update entries. Enumerate MSIX via `Windows.Management.Deployment.PackageManager`. Get winget source and upgrade data via the WinGet COM API (`Microsoft.Management.Deployment`) ([overview](https://www.mintlify.com/microsoft/winget-cli/com-api/overview)) **[unverified: in-process activation details from Rust; fall back to `winget` CLI]**.
- Silent uninstall resolution order: `QuietUninstallString` → MSI (`msiexec /x {ProductCode} /qn /norestart`) → detected installer engine (NSIS `/S`, Inno `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`) → interactive. Run the queue **serially**, because Windows Installer serializes anyway. Enforce a per-item timeout and capture the exit code (3010 means reboot required).
- "Size" comes from the scan model (`InstallLocation` subtree), never `EstimatedSize` alone. "Last used" is a best-effort composite of Prefetch `.pf` timestamps (admin), UserAssist, and the main exe's `atime` when the volume tracks it. Label it as an estimate.
- Leftover scan after uninstall checks install location, `%AppData%` and `%LocalAppData%` folders, and registry keys matching publisher plus product tokens. Results are **suggestions, Moderate tier, quarantined**.

**What would change my mind (safety):** if the Disk Cleanup handler route for `Windows.old` and WU cleanup proves unreliable or non-scriptable in Phase 6, fall back to owned takeown + handle-based delete behind the Expert tier. If quarantine on system volumes triggers Defender or Storage Sense conflicts, move to Recycle-Bin-only for user files and owning-tool-only for system stores.

---

## 6. Distribution

- **Installer: NSIS via the Tauri bundler, `installMode: perMachine`** (Program Files, admin). The Tauri NSIS default is per-user in `%LOCALAPPDATA%`, and per-machine requires admin ([Tauri Windows installer](https://v2.tauri.app/distribute/windows-installer/)). Per-machine is **required** by §4.3 and §4.5. Also emit a **WiX MSI** for IT/Intune deployments. The bundler supports both, and neither produces MSIX.
- **Rejected:**
  - **Velopack** ([`velopack`](https://crates.io/crates/velopack) 1.2.161, active): it is excellent, but its docs state it does not support privileged directories such as `C:\Program Files` (planned) and installs to `%LocalAppData%` by default ([Velopack Windows docs](https://docs.velopack.io/packaging/operating-systems/windows)). That conflicts with the broker trust model.
  - **MSIX as primary:** full-trust MSIX can carry elevated helpers, but scheduled elevated tasks, a broker writing to volume roots, and file-system virtualization add friction for no gain outside the Store.
- **Auto-update: [`tauri-plugin-updater`](https://crates.io/crates/tauri-plugin-updater) 2.14.0.** Signature verification is mandatory, with the public key embedded in config ([updater docs](https://v2.tauri.app/plugin/updater/)). Use `installMode: passive`. `quiet` cannot request admin, so it is unusable for per-machine installs. Expect a UAC prompt on update for per-machine installs **[verify in Phase 2]**. Host the update JSON and artifacts on GitHub Releases or a CDN.
- **Code signing: Azure Artifact Signing** (formerly Trusted Signing), about $9.99/month. Individual developers in the US and Canada are eligible. No hardware token, CI-friendly ([MS Learn: signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options)). **No option buys instant SmartScreen trust any more.** EV lost that in 2024, and EV, OV and Artifact Signing all build reputation over time. Implications:
  - **Start signing in Phase 2, months before launch**, with a consistent publisher identity, so reputation accrues during beta.
  - Sign **every** PE: app, broker, CLI, installer, uninstaller. NSIS generates `uninstall.exe` at build time inside the installer, so signing it needs an uninstaller-signing hook **[verify the Tauri bundler handles this]**.
  - Submit each release to the Microsoft Defender file-submission portal for false-positive review before public release.
  - Avoid malware-looking behaviors: no UPX or packers, no obfuscation, no PowerShell with encoded commands. Call APIs instead of shelling out, except for signed Microsoft tools (DISM, pnputil, msiexec).
  - A tool that reads raw volumes, deletes in system folders and runs uninstallers looks like a wiper to heuristics. Clean signing, a stable identity and early submissions are the mitigation.
- **Second channel:** list the signed Win32 installer in the **Microsoft Store**. Store installs of MSI/EXE show no SmartScreen prompt (UAC may still appear) (same MS Learn page). This is a cheap way to sidestep the reputation ramp for Store users.

**What would change my mind (distribution):** if Velopack ships per-machine support, its delta updates are worth a look. If the product goes Store-first, revisit MSIX with `allowElevation`.

---

## 7. Project structure and phased build order

### 7.1 Cargo workspace

```
vibetree/
├─ Cargo.toml                 # workspace; [workspace.dependencies] pins
├─ crates/
│  ├─ vt-win/                 # thin safe wrappers over windows/windows-sys: volume handles, overlapped I/O,
│  │                          #   FSCTLs, dir-info enumeration, security descriptors, process verification
│  ├─ vt-ntfs/                # raw $MFT reader + record parser (#![forbid(unsafe_code)] in parser), $Secure, $UpCase
│  ├─ vt-usn/                 # journal query/read/tail (or re-export usn-journal-rs)
│  ├─ vt-walk/                # work-stealing directory walker (FileIdExtdDirectoryInfo / FullDirectoryInfo)
│  ├─ vt-model/               # SoA arena, name interning, CSR build, aggregation, overflow segment,
│  │                          #   viewport queries, treemap layout, top-N, histograms, search
│  ├─ vt-snapshot/            # .vts format (mmap live cache + zstd archive), SQLite catalog, compare
│  ├─ vt-scan/                # orchestrator: pick engine per target, progress events, USN reconciliation
│  ├─ vt-rules/               # cleanup rule catalog (declarative TOML + Rust detectors), risk tiers, Plan builder
│  ├─ vt-ops/                 # executor: recycle (IFileOperation), quarantine ledger, handle-based delete,
│  │                          #   dehydrate, restore points, DISM/pnputil runners
│  ├─ vt-uninstall/           # registry/MSIX/winget enumeration, silent-arg resolution, queue, leftovers
│  ├─ vt-dupes/               # size-group → partial xxh3 → blake3 pipeline, hash cache
│  ├─ vt-export/              # CSV, JSON, HTML (self-contained), XLSX (rust_xlsxwriter 0.101.0)
│  ├─ vt-ipc/                 # broker protocol types (versioned enums), framing, shared-memory ring
│  └─ vt-testkit/             # VHDX fixture builder, synthetic 20M-node model generator, oracle diffing
├─ bins/
│  ├─ vt-broker/              # requireAdministrator; verbs only; depends on vt-ntfs, vt-usn, vt-ops, vt-ipc
│  └─ vt-cli/                 # clap 4.6.7: scan, export, compare, clean --dry-run/--execute, schedule
├─ app/
│  ├─ src-tauri/              # Tauri 2 host: commands = viewport queries over vt-model; broker client
│  └─ ui/                     # Svelte 5 + Vite; webgl treemap, virtual treegrid, charts, design tokens
└─ fuzz/                      # cargo-fuzz targets: mft record, attribute list, usn record, ipc frames
```

Dependency rule: `vt-model` has no Windows dependencies, so it is unit-testable and benchmarkable anywhere. Only `vt-win` contains Win32 `unsafe`. The broker links the minimum set. On bindings: the windows-rs README now recommends focused crates (`windows-registry`, `windows-core`, …) and says the `windows`/`windows-sys` umbrella crates are fine for binaries but should be avoided in reusable libraries ([windows-rs](https://github.com/microsoft/windows-rs)). Note that `windows` is at 0.62.2 (2025-10-06) while the focused crates are at 0.100.0 (2026-09-03). For `vt-win`, generate exactly the APIs needed with [`windows-bindgen`](https://crates.io/crates/windows-bindgen) 0.100.0 to keep compile times and version churn down.

### 7.2 Phases (riskiest first)

**Phase 0 — Scan engine bakeoff (2–3 weeks). The riskiest technical spike.**
- Build: a minimal raw-MFT reader (B), a `FSCTL_QUERY_FILE_LAYOUT` enumerator (C), and the walker as baseline. No UI. CLI output of totals and timings.
- Test corpus: the real `C:` (2–5M files), a **2–4 TB volume with 10M+ files** (generate synthetically into a VHDX if needed), and fixture VHDXs containing a file with 2,000 hard links, a heavily fragmented 50 GB file (attribute list), ADS, NTFS-compressed, sparse, WOF-compacted files, OneDrive placeholders, and unpaired-surrogate names.
- Exit criteria: **records/s ≥ 1M** (B or C); totals within 0.1% of the walker and of WizTree on the same volumes; exact match against the oracles on fixtures; **resident ≤ 52 B/node**; USN replay correctly repairs a scan taken during heavy churn.
- Decision: B vs C (§1.2).

**Phase 1 — UI throughput spike (2 weeks).**
- Tauri + Svelte shell against a **synthetic 20M-node model**: virtual treegrid, WebGL treemap with labels, extension chart, Mica + custom titlebar + Snap Layouts, light/dark mode, and per-monitor DPI changes.
- Exit criteria: viewport fetch p95 < 4 ms; 60 fps scroll; treemap frame < 8 ms (50k rects) on an Intel/AMD iGPU; steady-state RSS (core + WebView2) recorded. Run Narrator smoke tests on the tree.
- If missed, run the 3-day gpui prototype (§3.3).

**Phase 2 — Broker and trust chain (1–2 weeks).** Broker exe, hardened pipe, client verification, shared-memory scan transfer, handle-based delete with file-ID check, per-machine NSIS, Artifact Signing in CI, updater round-trip. Get an external security review of the broker verb surface here, not at the end.

**Phase 3 — Analyzer MVP (4–6 weeks).** Scan any target, tree + treemap + charts (extension, age, owner), top-N, details pane, snapshot save/open with USN fast reopen, CSV/JSON export. **Private beta starts here** (reputation building).

**Phase 4 — Safety layer + Safe-tier cleanup (3–4 weeks).** Plan/dry-run UI, Recycle Bin, quarantine with undo, cloud dehydrate, dev-cache rules (Safe/Moderate).

**Phase 5 — Power features (4–6 weeks).** Duplicates, search with filters, snapshot compare and history charts, HTML/XLSX export, CLI parity, scheduled scans.

**Phase 6 — System cleanup + uninstaller (4–6 weeks).** DISM, DriverStore, `Windows.old`/WU via cleanup handlers, restore points with 24 h detection, uninstall queue, leftovers, last-used. This is the highest *product* risk (third-party installer chaos), so it gets a broad installer test matrix in a VM farm.

**Phase 7 — Polish and hardening.** Accessibility audit, perf regression suite (scan time and B/node tracked in CI on fixture VHDXs), fuzzing in CI, crash reporting (opt-in), and the Store listing.

---

## 8. Top risks

1. **MFT parsing correctness at the edges** (attribute lists, WOF, cloud placeholders, hard-link attribution). A disk analyzer that is wrong is worse than a slow one. *Mitigation:* the Phase 0 oracle suite, fuzzing, and the `FSCTL_QUERY_FILE_LAYOUT` alternative as an escape hatch.
2. **An elevated broker becoming an EoP primitive** (junction swaps, client spoofing, verbs that are too generic). *Mitigation:* §4.3/4.4 design, per-machine install, and an external review in Phase 2.
3. **Destructive operations causing user data loss**, especially OneDrive placeholder deletes, `/ResetBase`, drivers and uninstallers. These are also the AV/SmartScreen reputation risks. *Mitigation:* tiers, plan-first UX, quarantine/undo, delegation to OS tools, restore points with honest 24 h messaging, and early signing plus Defender submissions.

(Also watch: WebView2 memory on low-RAM machines, and WinUI/`windows-reactor` maturing enough to make the native path compelling.)

---

## 9. Sources

**Verified this session (2026-10-24):**
- crates.io API, versions and dates quoted inline: tauri, wry, tauri-plugin-updater, window-vibrancy, egui, slint, iced, gpui-pre, gpui-component, floem, xilem, windows, windows-sys, windows-core, windows-reactor, windows-registry, windows-bindgen, ntfs, mft, ntfs-mft, ntfs-reader, usn-journal-rs, jwalk, rkyv, zstd, memmap2, rusqlite, blake3, xxhash-rust, rust_xlsxwriter, postcard, interprocess, crossbeam-deque, hashbrown, bytemuck, clap, velopack, accesskit, trash, cargo-fuzz, arbitrary: `https://crates.io/crates/<name>`
- npm registry: svelte 5.57.2, solid-js 1.9.17, react 19.3.1, vite 8.3.5, @tanstack/virtual-core 3.19.7, uplot 1.6.32, echarts 6.1.0, @tauri-apps/api 2.12.4
- FSCTL_ENUM_USN_DATA: https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_enum_usn_data
- FSCTL_QUERY_FILE_LAYOUT: https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/fsctl-query-file-layout
- QUERY_FILE_LAYOUT_INPUT: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_query_file_layout_input
- QUERY_FILE_LAYOUT_OUTPUT: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_query_file_layout_output
- STREAM_LAYOUT_ENTRY (windows-rs docs): https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/System/Ioctl/struct.STREAM_LAYOUT_ENTRY.html
- FILE_FULL_DIR_INFO: https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_full_dir_info
- SRSetRestorePointW (24 h throttle): https://learn.microsoft.com/en-us/windows/win32/api/srrestoreptapi/nf-srrestoreptapi-srsetrestorepointw
- Code signing options / SmartScreen: https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options
- Tauri IPC (binary Response, Channels): https://v2.tauri.app/develop/calling-rust/
- Tauri Windows installer (NSIS/MSI, per-user default, WebView2 modes): https://v2.tauri.app/distribute/windows-installer/
- Tauri updater (installMode, mandatory signatures): https://v2.tauri.app/plugin/updater/
- Slint licensing: https://slint.dev/pricing
- Velopack: https://velopack.io/ and https://docs.velopack.io/packaging/operating-systems/windows
- windows-rs README and releases: https://github.com/microsoft/windows-rs
- ntfs-mft README: https://github.com/wangfu91/ntfs-mft
- usn-journal-rs README: https://github.com/wangfu91/usn-journal-rs
- ntfs-reader README: https://github.com/kikijiki/ntfs-reader
- WizTree (MFT read, admin, API default for folders): https://diskanalyzer.com/
- tauri-plugin-frame: https://github.com/clarifei/tauri-plugin-frame
- Tauri window Effect enum: https://v2.tauri.app/reference/javascript/api/namespacewindow/
- WinGet COM API overview: https://www.mintlify.com/microsoft/winget-cli/com-api/overview
- W3C RQTF thread on GPU-rendered UIs (Zed): https://lists.w3.org/Archives/Public/public-rqtf/2024Mar/0022.html

**Standard Microsoft references cited but not re-fetched this session** (stable API docs):
- FILE_ID_EXTD_DIR_INFO: https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_extd_dir_info
- FindFirstFileExW: https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-findfirstfileexw
- FSCTL_READ_USN_JOURNAL: https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_read_usn_journal
- FSCTL_GET_NTFS_FILE_RECORD: https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_get_ntfs_file_record
- File attribute constants: https://learn.microsoft.com/en-us/windows/win32/fileio/file-attribute-constants
- CfDehydratePlaceholder: https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfdehydrateplaceholder
- IFileOperation: https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ifileoperation
- FILE_DISPOSITION_INFO_EX: https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_disposition_info_ex
- GetNamedPipeClientProcessId: https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientprocessid
- WinSxS cleanup (DISM): https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/clean-up-the-winsxs-folder
- PnPUtil syntax: https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/pnputil-command-syntax

**Explicitly unverified claims (measure or check before relying on them):** GPUI accessibility status; WebView2 baseline memory; `FILE_LAYOUT_NAME_ENTRY` parent reference and the admin requirement for `FSCTL_QUERY_FILE_LAYOUT`; updater UAC behavior with per-machine NSIS; WinGet COM activation from Rust; current Windows App SDK stable version (sources conflict); Everything's service design rationale; `jwalk` 0.9 metadata surface.
