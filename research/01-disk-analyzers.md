# 01 - Disk analyzer landscape (VibeTree product research)

Researched 2026-10-24. Source-confidence tags: **[V]** read directly from the cited page this session, **[S]** from a web-search summary (not read in full), **[K]** my background knowledge, not verified this session. Treat [K] as a to-verify list.

---

## 1. TreeSize (JAM Software)

Primary source (fetched live, both comparison tables parsed): <https://www.jam-software.com/treesize/editions.shtml> [V]
Feature prose: <https://www.jam-software.com/treesize/features.shtml> [V]

### 1.1 Editions and pricing (as listed on the page today)

| Edition | Price | Audience |
|---|---|---|
| Free | $0 (home, non-commercial) | Windows desktop |
| Personal | $25.20 / user / year | "Power user"; cloud/server scans are "Personal use only" |
| **Professional** | **from $49.00 / user / year** (annual billing), 14-day trial | Sys-admins and power users |
| Consultant | $288.00 / user / year | Portable (USB), unlimited client machines |
| SpaceObServer Enterprise | $600.00 / instance / year (price text truncated in my parse) | Server/agent/SQL based, multi-office |

All prices from the editions page [V]. Subscription (annual) model. Site / countrywide / worldwide licences exist for Professional.

### 1.2 Feature matrix (Free vs Personal vs Professional)

Y = included, - = not included. Taken from the second comparison table on the editions page [V].

**Scan targets**

| Feature | Free | Personal | Pro |
|---|---|---|---|
| Local drives, USB/external | Y | Y | Y |
| Mapped network drives (home/SMB) | Y | Y | Y |
| Windows server shares | - | Y (personal use) | Y |
| SharePoint | - | Y (personal use) | Y |
| Google Drive | - | Y (personal use) | Y |
| Amazon S3 | - | Y (personal use) | Y |
| Microsoft Azure (Blob) | - | Y (personal use) | Y |
| Outlook mailboxes | - | Y (personal use) | Y |
| Linux via SSH | - | Y (personal use) | Y |
| Mobile devices (MTP, WebDAV) | Y | Y | Y |
| Large distributed networks | - | - | Y |

Features page adds: drive images (VHDX), WebDAV, NAS/network neighbourhood search [V].
Note: the page's first (Pro vs Consultant vs SpaceObServer) table lists OneDrive nowhere; cloud list is SharePoint/GDrive/S3/Azure only. OneDrive is reachable only as a local sync folder (my inference).

**Views / analysis**

| Feature | Free | Personal | Pro |
|---|---|---|---|
| Folder size tree down to file level, Explorer-like | Y | Y | Y |
| Treemap (2D/3D), pie and bar charts | Y | Y | Y |
| Details view with extra columns (e.g. last-access date) | Y | Y | Y |
| Statistics by file type and file **owner** per branch | listed in features page; tier not broken out | | |
| Filter tree by user or file type | features page; tier not broken out | | |
| Distribution of space by **file age** | features page; tier not broken out | | |
| Largest-files list ("Find large files") | - | Y | Y |
| Browse results while scanning; multiple scans in parallel; auto thread tuning | features page | | |
| Include/exclude paths in scan | features page | | |
| Configurable columns per view and per export | features page | | |
| Real-time filtering during scan | - | Y | Y |
| Scan history | - | Y | Y |

**Search**

| Feature | Free | Personal | Pro |
|---|---|---|---|
| Filter by path/name, pattern and regex | Y | Y | Y |
| Advanced search (type, content, path length, files/folders, dir level) | - | Y | Y |
| Filter by Explorer columns | - | Y | Y |
| Saved search templates | - | Y | Y |
| Full-content text search | - | Y | Y |
| Find long paths | - | Y | Y |
| Duplicate file search (MD5 or SHA256 checksum) | - | Y | Y |
| Search AD user permissions | features page (Pro-class) | | |
| Search inside ZIPs, duplicate folders (v8.2) | home-page blog link [V] | | |

**File operations and NTFS**

| Feature | Free | Personal | Pro |
|---|---|---|---|
| Explorer context menu / drag and drop | Y | Y | Y |
| NTFS compression view/manage | Y | Y | Y |
| Long paths >255 chars | Y | Y | Y |
| Extended ops: archive, copy, move, delete, bulk rename, operation log, undo | - | Y | Y |
| Show NTFS permissions | - | Y | Y |
| Hardlink / symlink awareness (no double count) and dedupe via hardlinks | - | Y | Y |
| Alternate Data Streams shown and counted | features page; first table marks Y for Pro | | |

TreeSize does **not** list MFT scanning on either comparison table or the features page [V]; the speed-up claim on its site is multithreading ("Automatic optimization of the number of threads"). Whether it reads the MFT internally is unconfirmed here.

**Export / reports / automation**

| Feature | Free | Personal | Pro |
|---|---|---|---|
| PDF export | Y | Y | Y |
| Excel, CSV, HTML, SQLite, text, clipboard, email | - | Y | Y |
| Export with custom depth/detail | - | Y | Y |
| Email reports (SMTP) | - | Y | Y |
| Snapshot comparison (diff two scans, growth tracking) | - | Y | Y |
| **Scheduled scans and exports** | - | - | Y |
| **Command-line interface** | - | - | Y |
| **Portable (USB) install** | - | - | Y |
| Task Scheduler integration | - | - | Y |

Not in Pro (SpaceObServer only): SQL-stored scans, remote agents, web dashboard, permission-change tracking, API/scripting [V].

### 1.3 TreeSize user perception
- Vendor testimonial (not independent): "night and day difference when compared to Windirstat" - <https://www.jam-software.com/treesize>
- HN commenter prefers its layout: "Use nested bar graphs like TreeSize" - <https://news.ycombinator.com/item?id=46425147>
- The Free edition got slimmer: pie/treemap/PDF only; large-file list and duplicates now require paid tiers [V, editions page].

---

## 2. WizTree

Sources: <https://diskanalyzer.com/> , <https://diskanalyzer.com/faq> , <https://diskanalyzer.com/wiztree-vs-windirstat> , <https://diskanalyzer.com/donate>

- **Speed mechanism**: reads the NTFS Master File Table directly instead of walking directories. Confirmed independently by an HN commenter: "reads directly from the file system metadata tables" - <https://news.ycombinator.com/item?id=46478754> [V]. Vendor confirms fast mode needs elevation: "high speed NTFS scanning is only possible when running with admin rights" - <https://diskanalyzer.com/faq> [V].
- Limits: NTFS only for the fast path (falls back to slower normal scan otherwise); admin required; behaves poorly on network storage per one GHacks commenter (45+ min on a NAS vs WinDirStat 0-15) - <https://www.ghacks.net/?p=171207> [S]; hard-link detection and other users' folders weaker without admin (Wilders forum, 2017) [S]; MFT counts differ from "folder size" tools (FAQ explains unaccounted NTFS metadata) [V].
- UI: file tree plus cushion treemap plus file-type list; treemap zoom added in 4.02 [S]. Command-line CSV export and "MFT dump", advanced file search guide pages exist [V, nav links].
- Licensing: free for personal use; commercial use requires a supporter-code licence priced by org size - <https://diskanalyzer.com/donate> [V]. HN: "WizTree is no longer free for commercial use" - <https://news.ycombinator.com/item?id=48940840>. Free build shows a donate button.
- Also now on macOS (site newsflash) [V].
- Praise: HN "WizTree is _much_ better" than WinDirStat for speed - <https://news.ycombinator.com/item?id=46478754>; "a lot faster than WinDirStat" - <https://news.ycombinator.com/item?id=48939943>.

---

## 3. Other tools

### WinDirStat 2.x
- Not a "rewrite" per se: v2.0.1 (Oct 2024) was the first official release in 19 years; multithreaded scan, duplicates, x64/ARM64 - <https://blog.windirstat.net/20241016/windirstat-2-0-1-released/> [S].
- Verified in changelog <https://github.com/windirstat/windirstat/blob/master/CHANGELOG.md>: **2.5.0 "Added direct NTFS MFT scanning option"**; **2.8.0 added sunburst and flame-graph views**; current entry 2.9.3 [V].
- README feature set <https://github.com/windirstat/windirstat> [V]: multi-drive/folder scan with pause/resume; accelerated NTFS scan when elevated; largest files; file-type stats; logical vs physical size; hardlinks; free/unknown space; search by name/size/type/owner; filter by path/name/size/age with regex; duplicate detection with configurable hashes and "sparse hashing" (Probable duplicates); permissions inspection; **storage-tier cost estimate by modification age**; file-system watch; save/load CSV/JSON; CLI export (`/SaveTo`, `/SaveDupesTo`, `/SavePermsTo`, `/LoadFrom`); deleted-file recovery (NTFS/exFAT/FAT, admin); MTP devices; NTFS compression; hardlink dedupe; custom cleanup commands; dark mode; portable settings; winget/Store/choco/scoop. Free, GPL.
- Implication: WinDirStat 2.9 already matches a large slice of TreeSize Pro for free. VibeTree cannot win on the checklist alone.
- HN: v2 "uses the same approach as WizTree" - <https://news.ycombinator.com/item?id=48940106>.

### SpaceSniffer
- Freeware, portable, treemap-based - <http://www.uderzo.it/main_products/space_sniffer/index.html> [V]. Latest listed 2.2.0.27.
- Layered/zoomable treemap, live-updating while scanning, filter/tag expression syntax by size, age, name [K - verify].
- Sentiment: "SpaceSniffer is an even better version of WinDirStat" - <https://news.ycombinator.com/item?id=48371046>; "also good (and a single exe)" - <https://news.ycombinator.com/item?id=46429178>.

### DaisyDisk (macOS)
- $9.99 one-time, <https://daisydiskapp.com/> [V]. Concentric-ring sunburst ("neat, colorful rings" - The Verge quote on the site), Space-bar instant preview [V]. Drag-to-"collector" staging area before deletion [K - verify].
- Press: "very fast and very pretty" (site quotes); HN user "fast, well designed" - <https://news.ycombinator.com/item?id=8673335>.
- Criticism of sunburst: HN "The polar coordinate one is very pretty garbage" - <https://news.ycombinator.com/item?id=46425147>. Sunburst is for delight, not precise comparison.
- Cost resentment: some HN users object to paying when free alternatives exist - <https://news.ycombinator.com/item?id=8673001>.

### GrandPerspective / Disk Inventory X (macOS)
- Free treemap apps. Disk Inventory X site fetched, but GrandPerspective's own site fetch failed; no verified feature list. HN lists them as free alternatives - <https://news.ycombinator.com/item?id=6737090>. Features beyond "treemap, free" are [K].

### Disk Savvy (Flexense)
- <https://www.disksavvy.com/> [V]: analyzes disks, network shares, NAS, enterprise storage; categorisation/filters; pie charts; **history timeline charts**; built-in file classification; reports; SQL integration; command-line utility; separate DiskSavvy Server. v18.3 (2026-09-28) adds list-of-directories-from-file automation and conditional report generation. Closest direct TreeSize Pro competitor in feature shape.

### voidtools Everything
- <https://www.voidtools.com/faq/> [V]: NTFS volumes indexed automatically; results update in real time via the **NTFS USN Journal**; "Changes will not be missed when Everything is not running" because the journal persists. Folder indexes for non-NTFS, with a separate service/UAC note.
- Lesson for VibeTree: persist a USN cursor per volume so a re-scan is incremental (read only changes since last USN), giving instant "scan" on second launch.

### CLI tools (Rust highlighted)

| Tool | Lang | Notes |
|---|---|---|
| **dust** <https://github.com/bootandy/dust> | Rust | Tree with proportional bars; `-d` depth, `-t` group by filetype, `-z` min size, `-e/-v` regex, `-f` count files; bar "shadow" shows child as part of parent [V] |
| **dua-cli** <https://github.com/Byron/dua-cli> | Rust | "parallel by default and will max out your SSD"; interactive TUI with multi-stage delete safety; localized UI [V] |
| **diskus** <https://github.com/sharkdp/diskus> | Rust | Minimal parallel `du -sh`; fastest in the gdu table [V] |
| **gdu** <https://github.com/dundee/gdu> | Go | TUI, tuned for SSD parallelism; optional on-disk DB mode is much slower [V] |

Documented technique across these: aggressive directory-walk parallelism, nothing exotic. None document syscall-level tricks in the READMEs I read. (Windows-specific tricks - `FindFirstFileEx` with `FIND_FIRST_EX_LARGE_FETCH`, `NtQueryDirectoryFile` big buffers, `FSCTL_ENUM_USN_DATA` / raw `$MFT` read - are [K], not from these sources.)

---

## 4. User sentiment (quotes <15 words, with links)

Search caveat: the Reddit crawl returned nothing usable; HN via Algolia API worked; forum evidence is thin. I did not find Reddit threads, so no Reddit quotes.

Love:
- Speed of MFT-based tools: "Surprised no one mentioned WizTree which is a lot faster" - <https://news.ycombinator.com/item?id=48939943>
- Free + single exe: "SpaceSniffer is also good (and a single exe)" - <https://news.ycombinator.com/item?id=46429178>
- Pleasant UX: DaisyDisk "fast, well designed" - <https://news.ycombinator.com/item?id=8673335>
- WinDirStat v2 closing the gap: "just as fast" (as WizTree) - <https://news.ycombinator.com/item?id=48940106>

Hate:
- Commercial licensing friction: "WizTree is no longer free for commercial use" - <https://news.ycombinator.com/item?id=48940840>
- WinDirStat (classic) slowness; "pacmen munching" through the disk - <https://news.ycombinator.com/item?id=46478754>
- Treemap/sunburst readability: "pretty garbage" (polar charts) - <https://news.ycombinator.com/item?id=46425147>
- Paying for something free tools do - <https://news.ycombinator.com/item?id=8673001>
- WizTree on NAS: slow - <https://www.ghacks.net/?p=171207> [S]
- Mismatch/trust: a Wilders thread reported TreeSize showing the Windows folder as 14 GB, "impossible", while WizTree matched Disk Management - <https://www.wilderssecurity.com/goto/post?id=2706662> [S, 2017]. Accuracy of totals (hard links, WinSxS, compression, sparse files) is a trust issue.
- Nag/donate prompts: one AlternativeTo commenter contrasts SpaceSniffer's "no nagware" - <https://alternativeto.net/software/spacesniffer> [S].

Nothing found on TreeSize nag screens or UI clutter specifically; the TreeSize Free feature cuts (above) are the concrete grievance I can evidence.

---

## 5. UI patterns

Keep:
1. **Synced tree + treemap + details**: selecting in any pane highlights in the others (WinDirStat, WizTree, TreeSize). Table stakes.
2. **Progressive results while scanning**: TreeSize "Browse the results during scanning" [V]; SpaceSniffer live updates [K]; DaisyDisk animated build [K].
3. **Breadcrumb / zoom drill-down** on the treemap (SpaceSniffer, DaisyDisk, WizTree 4.02 double-click zoom [S]).
4. **Cushion shading vs flat**: WizTree matches WinDirStat's cushion look [S]; offer both, default to the one tested most readable.
5. **Colour by file type** with legend that doubles as an extension filter.
6. **Hover/tooltip with path, size, % of parent, file count, age.**
7. **Top-N files list** and **age/extension histograms** (TreeSize "distribution by file age" [V]; WinDirStat tier-cost-by-age [V]).
8. **Filters** by age, size, extension, owner, regex, applied live without a re-scan (TreeSize real-time filtering [V]).
9. **Staged destructive ops**: dua's multi-stage delete [V], DaisyDisk collector [K]; plus operation log/undo (TreeSize Pro [V]).
10. **Second view types**: sunburst/flame (WinDirStat 2.8 [V]) as optional, not default.
11. **Per-bar proportional bars in the tree** (dust) - cheap and more precise than area comparison.
12. **Incremental rescan** via USN journal (Everything [V]).

Avoid:
- Sunburst as the primary view (precision loss; HN dislike).
- Hiding core features behind tiers in Free (TreeSize Free grievance).
- Donate/nag buttons in the main window (WizTree free build shows one [V]).
- Admin-only fast path with silent fallback: always state which mode ran ("MFT fast scan" vs "standard") and why.
- Totals that disagree with Explorer/Disk Management without explanation: show allocated vs logical size and an "unaccounted metadata" row (WizTree FAQ [V]).
- Modal progress dialogs; blocking the UI until scan completes (classic WinDirStat).
- Scanning cloud/NAS with the local-NTFS strategy (WizTree NAS anecdote).

---

## 6. Performance bar

No controlled public benchmark of TreeSize vs WizTree vs WinDirStat on a 1-2 TB, multi-million-file drive exists that I could find. There are zero published TreeSize timings. All numbers below are anecdotal or vendor-run.

| Source | Setup | Result |
|---|---|---|
| WizTree vendor <https://diskanalyzer.com/wiztree-vs-windirstat> [V] | 25 GB HDD, WizTree 3.40 vs WinDirStat 1.1.2.80 (XP laptop) | 4.34 s vs 3 min 20 s (46x) |
| same | 460 GB SSD, Windows 10 | 5.23 s vs 1 min 55 s (22x) |
| PortableApps forum <https://portableapps.com/node/63362> [S, self-reported] | 248 GB NVMe | WizTree ~2 s vs WinDirStat ~105 s |
| same | 3.7 TB SATA RAID1 | WizTree ~1.5 s vs WinDirStat ~551 s |
| PCWorld <https://www.pcworld.com/article/2036835/review-find-out-whats-taking-up-space-on-your-drive-in-seconds-with-wiztree.html> [S] | 256 GB SSD / 2 TB HDD | 1.4 s / 7.45 s |
| diskus README [V], Linux, 15 GB, 100k dirs, 400k files, cold cache | | diskus 1.75 s; du 17.8 s; dust 21.4 s |
| gdu README [V], 90 GB, 100k dirs, 400k files, 500 GB SSD, cold cache | | diskus 4.49 s; gdu 4.72 s; pdu 5.97 s; dua 6.03 s; dust 6.18 s; du 30.6 s; ncdu 33.2 s |
| gdu warm cache [V] | same | diskus 271 ms; gdu 466 ms; dua 591 ms; dust 579 ms; du 1255 ms |

Takeaways:
- The MFT path is effectively "limited by sequential read of $MFT", seconds even for multi-TB volumes. That is the number to match.
- Plain parallel directory walking (Rust CLIs) reaches roughly 0.2-0.3 M files/s cold on Linux SSD (400k files in 1.7-6 s depending on tool/disk); gdu's DB-backed modes are 6-10x slower, so avoid on-disk stores in the hot path.
- WinDirStat classic took minutes; 2.x multithreading + MFT mode (2.5.0) narrows this.
- Windows non-MFT walking is slower than Linux due to Defender/CloseHandle overhead (HN note <https://news.ycombinator.com/item?id=47460078>) - expect worse numbers; measure.

---

## Implications for VibeTree

### Must-have for TreeSize Pro parity, ranked by user value

1. **Fast scan**: MFT fast path (admin/elevated) plus parallel directory-walk fallback for non-NTFS, non-admin, network. Show which mode ran.
2. **Synced tree + treemap + details**, progressive display during scan, sortable columns (size, allocated, files, %, modified, accessed, owner).
3. **Live filters and search**: name/path/regex, size, age, extension, owner, long paths; results without re-scan.
4. **Top-N largest files/folders; file-type breakdown; age distribution; owner stats.**
5. **Safe file operations**: delete/recycle, move, archive, bulk rename, op log + undo, Explorer integration (context menu, drag/drop).
6. **Duplicate finder**: size, then partial hash, then full hash (MD5/SHA256 equiv. or BLAKE3); hardlink dedupe option.
7. **NTFS correctness**: hardlinks, symlinks/junctions, alternate data streams, NTFS compression, sparse and cloud-placeholder files, allocated vs logical size, long paths. Accurate totals = trust.
8. **Snapshots and diff**: save scan, compare, growth-over-time.
9. **Export**: CSV, Excel, HTML, PDF, JSON, SQLite; configurable depth; email optional.
10. **CLI + scheduled scans** (Task Scheduler), headless export.
11. **Permissions view** (NTFS ACLs, owner, effective access) and long-path finder.
12. **Network/UNC/NAS scans** with a non-MFT strategy.
13. **Cloud/remote targets**: SharePoint, Google Drive, S3, Azure Blob, SSH. Lower priority: highest build cost, narrowest audience. Mobile (MTP/WebDAV) also low.
14. **Portable (single exe)** build - WinDirStat/SpaceSniffer/WizTree all offer it; cheap win for a Rust binary.

### Differentiators ("extras")
- USN-journal incremental rescan (Everything's trick) so reopening is instant.
- Single binary, no installer, no nag, free core. TreeSize's Free tier cuts and WizTree's commercial licence are open grievances.
- Optional sunburst and flame views (WinDirStat 2.8 has them) without making them default.
- Storage-cost-by-age estimate (WinDirStat has it) and cleanup recipes (temp, caches, node_modules, build dirs).

### Performance target to beat
- **Parity with WizTree on NTFS MFT scans**: roughly 2-8 s for a 250 GB-2 TB volume, UI interactive within ~1 s of start (progressive).
- **Fallback walker**: beat classic WinDirStat and TreeSize on non-MFT scans; initial goal is at least parity with Rust CLI throughput (about 400k files in under 6 s cold on SSD) and measure on Windows with Defender on. These numbers are my proposed targets, not published figures.
- Memory: keep millions of nodes compact (arena, interned names); a 10M-file tree should stay in low single-digit GB at worst. Proposed budget, not sourced.
- Build a public, reproducible benchmark (hyperfine-style, cold and warm) on a 1-2 TB, 5M+ file volume, since none exists. That itself is marketing.

### Open items to verify
- Whether TreeSize reads the MFT internally (not stated by vendor).
- Real TreeSize/WinDirStat 2.9 timing on a multi-million-file drive.
- Reddit sentiment (r/sysadmin, r/DataHoarder) was not retrievable.
- SpaceSniffer filter syntax, DaisyDisk collector, GrandPerspective features: [K] only.
