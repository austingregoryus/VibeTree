# VibeTree — product spec and build plan

*Draft 1, 2026-10-24. A decision document, not a design bible. Depth lives in [`research/`](research/); this file says what we are building, in what order, and what is still undecided.*

VibeTree is a Windows 11 disk analyzer in the TreeSize Professional class. It has three additions TreeSize does not have:

1. **A reclaim workflow.** Developer caches, AI model folders and Windows leftovers are found by rule packs, staged in one tray, and reviewed once before anything runs.
2. **A bulk uninstaller** that runs unattended, in the style of Bulk Crap Uninstaller.
3. **An honest "apps you haven't used" view.**

The core is written in Rust.

Mockups (11 boards, interactive where marked): https://claude.ai/artifact/77nmPC63GcecYj93KvCGUm. The artifact is private to you until you share it.

---

## 1. Read this first: two things that change the original ask

### 1.1 "Apps you haven't used in a long time" cannot be exact

Windows has no reliable source of per-app "last used" time that works without admin rights ([02 §B](research/02-cleanup-uninstall.md)):

- **UserAssist** is free to read, but it covers only Explorer launches. It can be silently switched off. On one test machine it stayed frozen for months while other activity was current.
- **BAM, Prefetch, SRUM and Amcache** are much better sources, but all of them need admin rights.
- **File last-access times** are polluted by scanners, antivirus and updaters.
- Bulk Crap Uninstaller has no last-used feature at all. Revo and Geek show only install date and size.

So VibeTree will:

- Show "Last used" with a **3-step confidence bar and an evidence tooltip** (the Apps mockup).
- Treat **"Unknown" as a first-class value**.
- Offer an optional elevated **"deep scan"** that adds BAM, Prefetch and SRUM.
- Never auto-select an app for removal on the strength of a single weak source.

"Unused 6 months+" is a ranked suggestion list, not a verdict.

### 1.2 This is a large project

The phased plan below adds up to roughly **23–33 weeks of focused solo work** (about 5½–8 months). The uninstaller and system cleanup alone are 4–6 weeks, because third-party installers are chaotic.

Two cheaper routes exist:

- **Ship Phase 3 as a standalone analyzer** first: P0–P3 is about 9–13 weeks, and already better than TreeSize Free.
- **Treat Phase 0 as a go/no-go gate.** If raw MFT parsing turns out to be a swamp, the product is still viable on the walker, just slower.

---

## 2. Where the two architecture opinions agree (settled unless you object)

Two independent agents (Claude: [03](research/03-architecture-claude.md); Codex: [04](research/04-architecture-codex.md)) were asked for firm recommendations. They agree on everything except the UI shell.

| Area | Decision |
|---|---|
| Core language | Rust. It owns scanning, the model, aggregation, search, snapshots and the broker. |
| NTFS scan | A raw `$MFT` reader of our own as the primary path. `FSCTL_QUERY_FILE_LAYOUT` is a challenger to promote if it is equally fast, which removes the on-disk-format dependency. `FSCTL_ENUM_USN_DATA` is **rejected as the main engine** because it returns no file sizes. |
| Fallback scan | A parallel directory walker using `GetFileInformationByHandleEx`. It covers non-NTFS volumes, SMB/UNC, non-admin scans and single folders. |
| Live refresh | USN journal replay with cursors stored in each snapshot. Journal entries are invalidations, not byte deltas. A truncated journal forces a rescan. |
| Model | A columnar arena with `u32` node IDs, interned names, and paths built only on demand. Budget: about 1–2 GB fixed at 20M nodes, plus names. Phase 0 measures the real figure. |
| Snapshots | A custom columnar checkpoint file, plus SQLite for the catalog, the quarantine ledger and schedules. |
| Size semantics | Logical, allocated and reclaimable bytes are kept separate. A hard link is counted once and attributed to one canonical path. Cloud placeholders show remote size separately and are **never read** during a scan. |
| Privilege | The UI runs **unelevated**. A short-lived signed broker launches through UAC on demand, once per session. It exposes a fixed verb set over a locked-down named pipe, and deletes by handle with a file-ID check. No Windows service in v1. Browsing never prompts. |
| Destruction | Plan, then review, then execute. A dry run *is* the plan. System stores go only through their owning tools. |
| Signing | Azure Artifact Signing on every EXE and DLL. EV certificates no longer bypass SmartScreen, so start a reputation-building private beta early. |
| Build order | The riskiest spike comes first: the scan-engine bakeoff. |

---

## 3. The one open decision: the UI shell

| | **Tauri 2 + Svelte 5 + WebGL2 treemap** (Claude) | **WinUI 3 / C# shell over a Rust core** (Codex) |
|---|---|---|
| Case for | Highest ceiling for custom visual polish and design iteration. Core and UI share a process; only viewport-sized binary payloads cross to JS. WebView2 is preinstalled on Windows 10 and 11. | Native Fluent typography, chrome, keyboard behaviour and UIA accessibility for free. The strongest "feels like Windows" baseline. |
| Case against | WebView2 adds memory (estimated 100–200 MB, unmeasured). ARIA for the tree grid and treemap must be hand-built. Two languages. | Adds C# and FFI marshalling, plus Direct3D/SwapChainPanel interop for the treemap. Slower layout iteration. Breaks "primarily Rust". |
| Runner-up | gpui (Zed). Accessibility is unverified. | — |

**Be aware of the bias.** The mockups are HTML/CSS, which tilts toward Tauri. The *design* ports to WinUI; the *code* does not.

**What decides it is a 2-week spike (Phase 1).** Build the same two hard views in the candidate shell or shells, against the same synthetic 20M-node model:

- a virtualized tree grid;
- a 50,000-rectangle treemap with labels, hover and zoom, while a simulated scan streams in.

Merged exit criteria:

| Metric | Target |
|---|---|
| Viewport fetch, core to UI, p95 | < 4 ms (fail above 8 ms) |
| Treemap frame time, 50k rects, mid-range integrated GPU | < 8 ms target; p95 must stay < 16.7 ms |
| Tree scroll | 60 fps |
| Steady-state RSS, core + shell | recorded; fail if the shell adds > 250 MB |
| Narrator smoke test on the tree | passes |

If you have no preference, build Tauri first and fall back to gpui. If you lean WinUI, the spike must build **both** shells, because WinUI is not in Claude's fallback path.

---

## 4. Scope: TreeSize Pro parity, by phase

The parity list is from [01 "Implications"](research/01-disk-analyzers.md). Phases are defined in §6.

| # | TreeSize Pro capability | VibeTree |
|---|---|---|
| 1 | Fast scan | P0 engine, P3 UI. Shows which mode ran (fast MFT or walker). |
| 2 | Synced tree, treemap and details; progressive display | P3 |
| 3 | Live filters and search (name, regex, size, age, type, owner) | Name search in P3. Full filters in P5. |
| 4 | Top-N files and folders; type, age and owner breakdowns | P3 |
| 5 | File operations | Recycle, quarantine and undo in P4. Reveal and terminal in P3. Explorer context menu in P7. **Move, archive and bulk rename: not v1.** |
| 6 | Duplicate finder | P5. Size, then 64 KiB head/tail xxh3, then full BLAKE3. Skips hard-link aliases and cloud files. |
| 7 | NTFS correctness (hard links, ADS, compressed, sparse, WOF, cloud, long paths) | P0 exit gate |
| 8 | Snapshots and compare | Save and open with USN fast reopen in P3. Compare and growth history in P5. |
| 9 | Export | CSV and JSON in P3. HTML and XLSX in P5. **PDF and SQLite export: not v1.** |
| 10 | CLI and scheduled scans | P5. Scheduled tasks are read-only and have no cleanup verbs. |
| 11 | Permissions / ACL view | **Not v1.** An owner column ships in P3. |
| 12 | Network / UNC / NAS scans | P3, using the walker |
| 13 | Cloud and remote targets (S3, SharePoint, SSH, MTP) | **Not v1.** Highest build cost, narrowest audience. |
| 14 | Portable single exe | **Not v1.** The broker trust model requires a per-machine install. A later portable build could be a read-only analyzer with no cleanup or uninstall. |

## 5. Mockup boards, by phase

The canvas shows the whole product. Most of it is **not** in the first shippable build.

| Board | Phase |
|---|---|
| Disk › Map (hero), Drive picker, Scanning a network share | P3 |
| Ctrl+K palette | Navigation and reveal in P3. Stage, duplicates and growth actions arrive with their features. |
| Cleanup rule packs, node_modules by project, Reclaim review | P4 for user-space packs (developer, AI models, temp, browsers). The System pack (drivers, WinSxS, Windows.old) arrives in P6. |
| History › what grew | P5 |
| Apps list, Uninstall pre-flight, Unattended queue | P6 |

---

## 6. Phased build order (riskiest first)

Durations are from [03 §7.2](research/03-architecture-claude.md) and are estimates.

| Phase | What | Exit criteria | Weeks |
|---|---|---|---|
| **P0** | Scan-engine bakeoff: raw MFT vs `FSCTL_QUERY_FILE_LAYOUT` vs walker. CLI only, no UI. | ≥ 1M records/s. Totals within 0.1% of the walker and of WizTree. Exact match on fixture VHDXs (2,000 hard links, fragmented attribute list, ADS, compressed, sparse, WOF, OneDrive placeholders, unpaired-surrogate names). Resident memory ≤ ~52 B/node. USN replay repairs a scan taken during churn. | 2–3 |
| **P1** | UI shell spike (§3) | The merged table in §3 | 2 |
| **P2** | Broker and trust chain: hardened pipe, peer verification, handle-based delete, per-machine NSIS, signing in CI, updater round-trip | External review of the broker's verb surface | 1–2 |
| **P3** | **Analyzer MVP**: any target, tree, treemap, breakdowns, top-N, details, save/open, CSV/JSON. **Private beta starts here.** | Flow A in [05](research/05-ux-direction.md): "what's eating my disk" in under 10 s | 4–6 |
| **P4** | Safety layer and user-space cleanup: plan UI, Recycle Bin, quarantine with 7-day undo, cloud dehydrate, dev-cache and AI-model rules, Reclaim tray | Flow B: reclaim developer caches safely | 3–4 |
| **P5** | Power features: duplicates, filters, compare and history, HTML/XLSX, CLI parity, scheduled scans | — | 4–6 |
| **P6** | System cleanup and uninstaller: DISM, DriverStore, Windows.old/WU via cleanup handlers, restore points, uninstall queue, leftovers, last-used | Flow C: 12 apps uninstalled unattended. Passes a VM installer matrix. | 4–6 |
| **P7** | Polish and hardening: accessibility audit, performance regression suite in CI, fuzzing, opt-in crash reports, Store listing | — | 3–4 |

---

## 7. Safety model

Every destructive action has a tier. The tier decides how reversible the action is and how much friction the UI adds. The tiers match the Review mockup.

| Tier | Examples | What happens | When the space comes back |
|---|---|---|---|
| **Rebuildable** | Package-manager caches, stale `node_modules` / `target` / `.venv`, browser cache subfolders, temp files older than 24 h | Really deleted. The UI shows the rebuild command. The tool's own clean command is used where one exists (`npm cache clean`, `pip cache purge`, …). | Immediately |
| **Recoverable** | Duplicates, ISOs, user files | Moved to a hidden same-volume holding folder, a metadata-only rename. Undo from History for 7 days, then purged. | **After the purge**, which the UI says plainly |
| **Permanent** | Old driver packages, WinSxS component cleanup, Windows.old, uninstalls | Only through Windows' own tools: `pnputil /delete-driver` **without `/force`**, `DISM /StartComponentCleanup` **without `/ResetBase`**, and the cleanmgr handlers. A restore point is made first. | Immediately |

Rules that must be designed in from day one:

- **Never delete a OneDrive placeholder** as a way to free space; that deletes the cloud copy. The primary action is "Free up space", which dehydrates it.
- **Never read a placeholder** while hashing or searching, because reading it starts a download.
- **Restore points:** Windows silently skips creating one if another exists from the last 24 hours. Detect that and say "Using restore point from 3 h ago". Do not change the frequency registry setting.
- **Docker/WSL `.vhdx` files are containers, not junk.** Offer compaction only, after a shutdown warning.
- **`C:\Windows\Installer` is report-only.** It is big and readable by anyone, but only safe to prune with Windows Installer API correlation.
- **Old drivers:** "old" means not bound to any present device according to SetupAPI, not merely an older version.
- **Never use `Win32_Product`.** Querying it triggers MSI self-repair.

**Uninstaller.** The design borrows Bulk Crap Uninstaller's proven mechanics (Apache-2.0, so the ideas transfer cleanly) — see [02 §A3/E2](research/02-cleanup-uninstall.md):

- **One UAC prompt** for the whole batch.
- **MSI-class jobs run in one serial lane.** Inno, NSIS and Store jobs may run 2–3 at a time.
- **Completion is detected by following the process tree** with a job object, not by the exit code alone.
- **NSIS "silent" uninstalls are UI automation**, because `/S` is unreliable.
- **Apps that need the user run at the end**, so the user can walk away during the rest.
- **Leftovers are scored additively** with stated reasons. Only "good" matches are preselected. Registry keys are exported before deletion.

## 8. Licences of prior art

| Source | Licence | What we can take |
|---|---|---|
| BleachBit cleaner definitions | GPL-3.0+ | Ideas only — no code or data |
| winapp2.ini | CC BY-SA 4.0 | Ideas only — no code or data |
| DriverStore Explorer | GPL | Ideas only — no code or data |
| Bulk Crap Uninstaller | Apache-2.0 | Code is usable with attribution, though we are writing Rust anyway |

All of these are **ideas only, not code or data**, unless we deliberately accept the licence.

## 9. Top risks

1. **MFT parsing correctness at the edges**: attribute lists, WOF, cloud placeholders, hard-link attribution. A wrong disk analyzer is worse than a slow one. *Mitigation:* the P0 oracle fixtures, fuzzing, and `FSCTL_QUERY_FILE_LAYOUT` as an escape hatch.
2. **The elevated broker becoming a privilege-escalation primitive**: junction swaps, client spoofing, verbs that are too generic. *Mitigation:* a fixed verb set, handle-based deletes with ID checks, a per-machine install, and an external review in P2.
3. **Data loss from destructive operations**, which is also the SmartScreen and antivirus reputation risk. *Mitigation:* tiers, plan-first UX, quarantine, delegation to OS tools, and honest restore-point messaging.
4. **Last-used accuracy** (§1.1). *Mitigation:* confidence, "Unknown" as default, and an optional deep scan.
5. **Scope** (§1.2). *Mitigation:* P3 is a shippable product on its own.

## 10. Deliberately not building (v1)

These are absent on purpose. They are ruled out, not merely deferred.

- A health score, "PC optimizer" dashboard or registry cleaner.
- Sunburst or flame views as the default. The treemap is the hero; a sunburst may come later as an option.
- Cloud and remote scan targets (S3, SharePoint, SSH, MTP), a permissions view, PDF export, bulk rename, move/archive.
- Automatic or scheduled *cleanup*. Schedules only scan.
- `DISM /ResetBase`, hibernation-file and pagefile changes. These are shown as information only.
- A portable build (§4 #14).

## 11. Research index

- [01 — Disk analyzer landscape](research/01-disk-analyzers.md): TreeSize editions and pricing (from $49/user/year), WizTree, WinDirStat 2.x, the performance bar.
- [02 — Cleanup and uninstall](research/02-cleanup-uninstall.md): BCU internals, last-used sources, junk categories ranked by size × safety.
- [03 — Architecture (Claude)](research/03-architecture-claude.md): the Tauri pick, phases, the broker, the safety model.
- [04 — Architecture (Codex)](research/04-architecture-codex.md): the WinUI pick, size contract, history model.
- [05 — UX direction](research/05-ux-direction.md): information architecture, the three flows, treemap rules, palette and type, slop tells.

## 12. Open decisions

1. **UI shell:** Tauri, WinUI, or let the P1 spike decide (§3).
2. **Mockup feedback:** what to change before any code exists.
3. **Ship strategy:** a full v1, or the P3 analyzer first (§1.2).
