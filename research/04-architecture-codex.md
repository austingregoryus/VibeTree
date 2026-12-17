# VibeTree: architecture recommendation

2026-10-24. **Pick WinUI 3/C# over a Rust core, bulk NTFS metadata scanning, and an unelevated UI with an on-demand elevated broker.**

**Evidence:** “Fact” denotes documented behavior; “Design” denotes my recommendation; “Hypothesis” denotes an unmeasured target. No implementation or benchmarks were performed.

## 1. Scan engine

**Design: both.** Raw MFT parsing is the primary NTFS baseline; `FSCTL_ENUM_USN_DATA` provides a supported namespace fallback and reconciliation tool. **Fact:** its [USN records](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-usn_record_v2) contain identities, names and attributes, **no file sizes**. Calling it “a complete fast disk scanner” is wrong.

Read the unlocked, mounted volume read-only; bootstrap and follow $MFT extents, read large sequential batches, and parallelize decoding with bounded queues. Validate sector fixups, record sequence numbers, lengths, runlists, overflow and $ATTRIBUTE_LIST continuation records. Retry unstable records and mark unresolved coverage. Suppress DOS-name aliases while retaining genuine hard links. Microsoft documents [multiple records per file](https://learn.microsoft.com/en-us/windows/win32/devnotes/master-file-table); a one-record parser is insufficient.

Also spike [`FSCTL_QUERY_FILE_LAYOUT`](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_query_file_layout_input): it offers bulk names/streams, including resident streams with the correct flag. Use it to enrich the supported fallback. If it meets the same measured throughput, promote it over raw parsing: avoiding an on-disk-format dependency is valuable. That performance equivalence is a **hypothesis**, not a fact.

**Size contract:** expose logical bytes, allocated stream bytes, and estimated reclaimable bytes separately. Sum all $DATA streams, including ADS; resident data consumes no separate data clusters. For compressed/sparse streams use actual allocated clusters, excluding holes, across all extents; never round EOF and call it allocation. Cross-check against [attribute allocation metadata](https://learn.microsoft.com/en-us/windows/win32/devnotes/attribute-record-header) and handle-based [stream queries](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_stream_info). WOF/shared backing needs explicit handling. Keep NTFS metadata and unexplained volume usage separate.

One file entity can have several name edges. Count allocation once globally; attribute it to one deterministic canonical edge for additive charts, and expose every link. Deleting one link usually frees nothing while others survive. Reclaim estimates must consider links outside the selected subtree.

Detect cloud reparse tags. Use metadata-only opens and [Cloud Files placeholder information](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/ns-cfapi-cf_placeholder_standard_info) for residency; never read placeholder contents during scanning. Show remote logical size separately; skip dehydration/hydration side effects. Treat unsupported providers as unknown.

**Fallback:** enumerate directories in batches through `GetFileInformationByHandleEx` using [directory metadata](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_full_dir_info); use FindFirstFileEx where unsupported. Bound work queues, handles and concurrency per device/server; tune HDD concurrency lower than SSD/SMB. Preserve long paths, cancellation and access-denied counts. Do not follow junctions by default; explicit traversal needs volume/file-ID cycle detection. Allocation/owner enrichment is progressive, with unknown values distinguished from zero.

**Live refresh:** capture journal ID/cursor before baseline, then replay changes through a captured end cursor. Coalesce dirty IDs and requery current sizes/names; journal entries are invalidations, not byte deltas. Handle renames, hard-link changes and reused IDs. [Journal replacement or truncation](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-read_usn_journal_data_v0) forces rescan. This converges; it is not an atomic snapshot. Offer VSS later for consistent local captures. SMB notifications require periodic reconciliation.

## 2. Model and history

**Design:** Rust owns columnar arenas, not millions of allocated objects. Budget **64 bytes/entity + 32 bytes/name edge**: entity identity, three timestamps, logical/allocation sizes, owner/extension keys and flags; edge entity/parent IDs, 64-bit name offset, length and adjacency. Use u32 arena indices, full NTFS reference including sequence, and side storage for 128-bit fallback IDs. Store names losslessly in segmented WTF-8 arenas; build full paths only on demand.

**Hypothesis:** approximately 96 fixed bytes per ordinary single-link node means 1.92 GB at 20M, before names/indexes. Target 3–5 GB steady and under 6 GB peak on representative names; long names/many links can exceed this. Directory totals and exceptional stream/link data live in side arrays. Resolve NTFS security IDs through $Secure:$SDS to owner SIDs, validating against security APIs; a security ID is not an owner SID. Cache account names; enrich walker owners progressively and preserve unknowns.

Build adjacency, then aggregate bottom-up in O(N). Update dirty ancestors in batches; publish immutable generations. Rust computes extension/age/owner histograms, bounded top-N heaps and cancellable search. Keep duplicate hashing separate: size buckets, sample hash, full hash, then byte verification before destructive action; exclude hard-link aliases and cloud content by default.

Persist versioned, checksummed columnar checkpoints plus bounded delta segments, atomically committed; SQLite holds the small history catalog, not the hot node graph. Memory-map checkpoints and compact periodically. Store volume identity, journal ID/cursors, scan scope, coverage and accounting version. Compare by volume + full file identity, separately diff name edges; uncertain/recycled identity becomes delete/add. Cross-volume moves cannot be proven from IDs. Stream comparisons without loading two complete models.

## 3. UI: WinUI 3 C# shell

**Design:** WinUI 3, exactly one shell. It offers the strongest starting point here for Windows typography, window chrome, keyboard interaction, accessibility and Fluent behavior. Distinctiveness should come from deliberate spacing, color, information hierarchy and motion.

Flatten expanded tree rows into an indexed, paged projection backed by a virtualizing ListView; never create 20M view models. Draw the treemap with instanced Direct3D rectangles in SwapChainPanel, viewport culling, label thresholds and spatial hit testing. [WinUI supports swap-chain rendering](https://learn.microsoft.com/en-us/windows/apps/develop/win2d/using-win2d-without-built-in-controls); **60fps at 50,000 rectangles is a hypothesis** requiring measurement. Supply accessible tree equivalents.

Use a narrow C ABI/PInvoke boundary with opaque handles, explicit buffer ownership, cancellation and batched row/rectangle buffers. Only broker traffic crosses processes. No per-node calls or full-model copies into C#; synchronize views through stable IDs and generation numbers.

**Judgment:** Tauri can perform well with WebGL, but native behavior and accessibility require more deliberate integration. Egui optimizes engineering tools; Slint/Iced/gpui would require more custom desktop-control work for this scope. WinUI adds C# and rendering interop and loses web-layout velocity, but wins overall delivery velocity toward this particular Windows product. Framework choice alone guarantees neither polish nor speed.

## 4. Privilege boundary

**Design:** keep UI/core unelevated; launch a signed, short-lived Rust broker through UAC. Separate read-only scan authority from mutation sessions; no permanent SYSTEM service initially. Parse untrusted disk records outside the elevated broker in a restricted worker.

Use local named pipes with explicit initiating-logon ACLs, remote rejection, first-instance protection and verified peer tokens/process identity. [Default pipe permissions are too broad](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights). Bound protocol messages; allow only approved volumes and typed operations, never arbitrary commands/device paths. A nonce alone is not authentication. Handle alternate-admin credentials explicitly; protect privileged indexes/exports from other users.

Scheduled scans use Task Scheduler and the same CLI, with explicitly authorized elevated read-only tasks, protected executable/config paths and no cleanup verbs.

## 5. Destruction and distribution

**Design:** preview a concrete plan, then revalidate identity, size and reparse boundaries through handles at execution. Recycle user files where supported; require explicit permanent-deletion approval otherwise. Log per-item results; cancellation cannot undo completed uninstallers.

Cleanup uses adapters: supported cleanup for Windows.old; [DISM component servicing](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/clean-up-the-winsxs-folder), never WinSxS deletion or default ResetBase; [pnputil](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/pnputil-command-syntax) only for validated unused packages, never default force. Distinguish regenerable dev caches from projects/environments; WSL/Docker VHDX files are valuable containers, not junk. Use provider-supported pruning/compaction.

Inventory HKCU/HKLM uninstall keys in both registry views plus MSIX/winget, deduplicating package identities. Serialize uninstall jobs with timeout/reboot states. Prefer MSI product IDs, MSIX APIs and [exact winget identities](https://learn.microsoft.com/en-us/windows/package-manager/winget/uninstall). Use known silent contracts; never guess switches or elevate arbitrary user-writable uninstall strings. Leftovers are reviewable suggestions. Last-used is a confidence-tagged hypothesis derived from available execution evidence such as UserAssist; show unknown when absent. File access times are not execution evidence.

Ship a signed MSI with self-contained WinUI dependencies. Sign/timestamp every EXE/DLL, protect installation paths, verify update signatures and prevent rollback to vulnerable versions. Test clean-machine install/update/uninstall. **Fact:** [EV signing no longer bypasses SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation).

## 6. Build order

1. **Riskiest spike:** compare raw MFT, ENUM + bulk layout, and walker on real 5–20M-file volumes. Measure cold/warm complete scans, allocation correctness, bytes read and peak RAM against WizTree plus independent API fixtures. Include fragmented MFT, ADS, hard links, sparse/compressed/WOF/cloud files and concurrent mutations. Do not promise seconds from drive capacity alone.
2. Prove 20M-node memory and paged tree responsiveness, plus 50,000-rectangle treemap p95 frame time under 16.7ms while scanning.
3. Deliver read-only scanner, shared CLI, search/top-N/charts, snapshots/compare, export and scheduled scans.
4. Add journal convergence and duplicate discovery.
5. Add cleanup and uninstall adapters last, with adversarial pipe/path tests and disposable-VM recovery/reboot tests before release.

