# 05 — UX & Product Design Direction

*VibeTree — Windows 11 disk space analyzer, junk/cache finder, bulk uninstaller. Rust core.*
*Status: opinionated direction for mockups. Written 2026-10-24. Decisions are stated as decisions; push back on them explicitly rather than treating them as options.*

---

## 0. The thesis in one paragraph

VibeTree is **one disk, one selection, one commit**. Every surface — the disk map, the cleanup rules, the app list — is a way of *finding* space. All of them feed a single staging area called **Reclaim**. Nothing is deleted or uninstalled from where you found it. You mark things anywhere in the app, review once, approve elevation once, and commit once. Then VibeTree churns through it — file deletes, cache purges, DISM cleanup, twelve silent uninstalls, the leftover scan — while you go get coffee. That is the product. Speed is table stakes (WizTree already owns "fast"); the switch reason is that **nobody else lets you find space across files, caches and apps and reclaim it in one safe, unattended pass**.

---

## 1. Information architecture

### Verdict

**Three peer sections — Disk, Cleanup, Apps — plus History, all sitting on one shared scan index, and all feeding one global Reclaim tray.** Not "everything is a lens on the tree."

### Why not one unified lens view

The "everything is a lens on the same tree" idea is elegant on paper and dishonest in practice:

- **Cleanup is a lens on the tree** — true. A rule pack ("Developer caches") is just a saved query over the scan index. So Cleanup *reuses* the tree's data model, and any cleanup item can be revealed in the map with one keystroke.
- **Apps is not a lens on the tree.** Its source of truth is the registry uninstall keys, MSI database, AppX/MSIX packages, winget, and usage telemetry (Prefetch, UserAssist). An app's install folder is a node in the tree, but its *size*, *last used*, and *uninstall command* are not. Forcing apps into the tree produces a worse tree and a worse app manager.
- **The jobs are different.** "What is eating my disk?" is exploratory and visual. "Free 30 GB safely" is a checklist. "Get rid of 12 apps" is a batch operation. Each deserves a layout optimized for it.

What unifies the app is not the nav — it's **shared selection semantics and the Reclaim tray**. **Checked = staged**, everywhere: ticking a row's checkbox or pressing `Space` puts the item in the Reclaim tray immediately. There is no separate "Add to Reclaim" step, and selection (highlight) is distinct from staging (checkbox). The tray in the title bar always shows the running total. That gives the "one app" feeling without contorting the IA.

### Nav structure

Left rail, 56 px wide, icon + short label under the icon (Windows 11 Store / Photos pattern — not a 280 px hamburger NavigationView; the content needs the width).

| Rail item | Shortcut | Contains |
|---|---|---|
| **Disk** | `G D` | Sub-tabs: **Map** (tree + treemap), **Largest**, **Types**, **Age**, **Owners**, **Duplicates**. Search/filter is a bar inside Disk, not a section. |
| **Cleanup** | `G C` | Rule packs: **System**, **Browsers**, **Developer**, **AI models**, **Temp & logs**. One list, grouped. |
| **Apps** | `G A` | Installed apps table, uninstall queue, leftovers. |
| **History** | `G H` | Snapshots, **Compare** ("what grew since…"), scheduled scans. |
| *(bottom)* Settings | `Ctrl+,` | Exclusions, rule tuning, schedules, integration, appearance. |

Title bar (custom, 48 px, Mica shows through):

- Left: app glyph + **scan target pill** ("C: · Windows · 476 GB · scanned 2 min ago ▾") — click to switch targets/drives/shares.
- Center: **command bar** (`Ctrl+K`) — looks like a search field, is the command palette.
- Right, before caption buttons: **Reclaim tray button** — "Reclaim · 41.3 GB" with item count. Empty state: just the glyph, muted, no number.

Bottom status bar (28 px): items / files / folders in current view, logical vs on-disk size, snapshot age, elevation state ("Admin · MFT"), and background job progress.

### Landing screen

**No home dashboard.** The landing screen *is* Disk › Map.

- **First launch:** Disk › Map in its empty state = the drive picker (Section 7, screen 1). C: is pre-focused; `Enter` scans it. We do not auto-trigger a UAC prompt on launch — that is hostile. One keystroke is the cost.
- **Every launch after:** open straight to the last snapshot of the last target, rendered instantly from disk (snapshots are cached), with "Snapshot from 2 h ago · Rescan (F5)" in the status bar. If "rescan on open" is enabled (default on for local NTFS drives), the rescan runs in the background and the map updates in place with a subtle cross-fade — no spinner over content.

Justification: the first thing a power user wants is the picture. A KPI dashboard ("Disk health: 72%!") is a wall between them and the picture.

---

## 2. The three flows that must be flawless

### Flow A — First launch → "what's eating my disk" in under 10 seconds

Budget: launch 1 s, UAC 2 s, MFT scan 3–5 s on a typical 500 GB NVMe system drive, first meaningful paint immediately after.

1. **Launch.** Window opens at 1440×900 (or remembered size) in under 1 s. Disk › Map empty state: a horizontal list of volume cards — drive letter, label, file system, used/free bar, "Fast scan (MFT)" or "Standard scan" tag. Network shares and "Choose folder…" sit below. C: is focused.
2. **`Enter` (or click "Scan C:").** UAC prompt for the elevated scan broker. Copy under the button, set in advance so the prompt isn't a surprise: *"Reading the drive index directly needs administrator access. It's ~20× faster than walking folders."* Secondary link: "Scan without admin (slower)".
3. **Scan in progress.**
   - **MFT path (NTFS, elevated):** the MFT read is effectively all-or-nothing, so show an honest determinate bar keyed on MFT records read ("1.42 M of 1.9 M records"), plus a live counter of bytes accounted for. Do not fake a progressive treemap from partial MFT data that will reshuffle.
   - **Walk path (non-NTFS, network share, non-admin):** genuinely progressive. Top-level folders appear in the tree immediately, sizes shown as `≥ 12.4 GB` in a muted weight while counting, settled values switch to full weight. The treemap draws top-level blocks as they resolve; unresolved blocks render with a fine diagonal hatch and a "counting" label. A "Largest so far" mini-list (top 10 files) updates live in the inspector area.
   - **Stability rule:** rows never reorder under the pointer. Live re-sort happens at most once per second, animated (150 ms), and is suspended while the pointer is over the tree or a row is keyboard-focused.
   - Cancel is `Esc`; a cancelled walk keeps its partial result, labeled as partial.
4. **Result (first paint).** Split view: tree on the left, sorted by size, **auto-expanded along the single largest path two levels deep** (e.g. `C:\Users\<user>\AppData\Local` already open). Treemap on the right, colored by category. The largest item is pre-selected so the treemap shows its outline and the status bar names it. The answer to "what's eating my disk" is on screen without a click.
5. **One quiet hint, once.** A single inline hint in the status bar on first result: *"Space marks anything for Reclaim. Ctrl+K for every action."* Dismisses on first use. No coach-mark tour, no modal.
6. **Cross-sell, not nag.** If the scan found >5 GB in known rule-pack locations, the Cleanup rail item gets a small numeric badge ("38 GB"). That's it. No banner, no toast.

### Flow B — Reclaim developer caches safely

The user is a developer with 40 GB of `node_modules`, three `.venv`s, cargo `target/` dirs, a 60 GB WSL disk and 90 GB of ollama/HuggingFace models.

1. **Open Cleanup** (`G C`). One list, grouped by pack. Header is plain text + one bar: *"Found 186 GB reclaimable on C:"* above a single stacked horizontal bar of the volume (used · reclaimable-hatched · free). No tiles.
2. **Developer pack row** → expands (or `→`) into a sub-list grouped by **kind** (node_modules, Python venvs, Cargo target, package-manager caches, Docker/WSL, AI models).
3. **node_modules group is grouped by project, not by folder.** Each row: project name (from `package.json`), path in mono, size, **"last touched"** (newest mtime of the project's source files, *excluding* node_modules itself), and git state if it's a repo ("clean", "3 uncommitted", "no remote"). Default sort: size × staleness. Projects untouched >90 days carry a quiet **"Suggested"** marker; projects touched within 14 days never do. Suggestions are not pre-checked (checked = staged, and the app never stages on the user's behalf); a single **"Stage suggested (31 · 118 GB)"** button in the group header does it in one click.
4. **Every developer item shows its rebuild command inline**, in mono, in muted text: `npm install`, `uv sync` / `pip install -r requirements.txt`, `cargo build`. This is the trust signal: it tells the user *exactly* what deleting costs them. Package-manager caches show "Re-downloads on demand."
5. **Special handling where "delete" is the wrong verb:**
   - **WSL / Docker `.vhdx`:** deleting files inside doesn't shrink the disk. Offer **"Compact"** (shut down WSL/Docker Desktop, compact the VHDX), with estimated recoverable space and a clear "This will stop WSL and Docker Desktop" line. Offer "Unregister distro" only behind the item's action menu, tiered Permanent.
   - **ollama:** list models by name/tag with size and last-used; removal goes through `ollama rm`, not raw file deletes, so its manifest stays consistent.
   - **HuggingFace cache:** group by repo + revision; detached/older revisions marked Suggested, latest revision of each repo not.
6. **Stage.** Tick rows, press `Space`, or "Stage suggested". Each check lands in the tray instantly and the tray counter animates up — the DaisyDisk collector feel. Nothing has been deleted.
7. **Review & commit** (Reclaim drawer → "Review…", or `Ctrl+Enter`). Items grouped by tier (see risk model below). For this flow almost everything is **Rebuildable**, so the review is one screen with a single primary button: **"Reclaim 142 GB"**. If any Permanent item is present, the button is preceded by one inline line: *"2 of 31 items can't be undone"* with those two listed. No modal-on-modal.
8. **Execution.** Runs in the background; the drawer shows per-item progress. Processes holding files open (VS Code's TS server, a running `cargo watch`) are detected before the run and reported as "Skipped — in use by Code.exe" with a "Retry" action, not as a failure dialog.
9. **Result.** A single quiet toast + drawer summary: *"Freed 139.6 GB. 3 items skipped (in use)."* The map updates in place.

#### Risk model — communicated once, by tier, never by nagging

Every reclaimable item carries exactly one of three tiers. Shown as a small glyph + word badge (never colour alone):

| Tier | Glyph | What happens | Undo |
|---|---|---|---|
| **Rebuildable** | circular arrow | Deleted for real (caches, build outputs, temp). Recycling 40 GB of node_modules is pointless and the Recycle Bin can't hold it anyway. | The rebuild command, shown inline. |
| **Recoverable** | undo arrow | User files (largest files, duplicates, old downloads). **Moved to a VibeTree holding area on the same volume** (a rename — instant, regardless of size), kept 7 days, then purged. Falls back to Recycle Bin on volumes where that isn't possible. | Undo toast for 10 s; "Restore" in History › Held items for 7 days. Space shows honestly as *"Freed 38.2 GB now · 4.1 GB held until Oct 31 (purge now)"*. |
| **Permanent** | lock | System cleanups (DISM component store, Windows.old, DriverStore old versions, Windows Update leftovers), app uninstalls, WSL unregister. | None, except a System Restore point (created once per commit that contains Permanent items, default on). |

Rules: no confirmation dialog for Rebuildable. No confirmation dialog for Recoverable (undo replaces confirmation). Permanent gets **one** aggregated inline acknowledgement at commit time. Never "Are you sure?" twice. Never a dialog per item.

### Flow C — Bulk uninstall 12 apps, unattended

1. **Open Apps** (`G A`). Dense table: real app icon (from the exe/package — shell icons are correct here), name, publisher, **size**, installed, **last used**, source (Win32 / MSI / Store / winget), and an "uninstall mode" column showing a small glyph: *silent* / *needs you* / *unknown*.
2. **Sort by "biggest × longest unused"** via the column header or a preset chip ("Unused 6 mo+", "Largest", "Recently installed", "Store apps"). "Last used" is heuristic (Prefetch, UserAssist, file access times) and is labeled as such: values show as "~8 mo ago" with a tooltip naming the evidence source; "Never seen" when there's no evidence. Honesty beats false precision.
3. **Check apps** with checkboxes / `Space` / `Shift+click` — each check stages it in Reclaim. A sticky footer (56 px) shows the running subtotal *"12 apps staged · 38.4 GB"* and one button, **"Uninstall now…"**, the only shortcut past the tray: it opens pre-flight for just the checked apps. (Otherwise they're committed with everything else from the Reclaim review.) System-critical and Microsoft-signed framework components (VC++ runtimes, .NET runtimes, WebView2, drivers) are hidden by default behind a "Show system components" toggle; if shown and selected, they're flagged Permanent with "Other apps may depend on this."
4. **Pre-flight screen** (before anything runs) — the most important screen in the flow:
   - Splits the 12 into **"9 will run silently"** and **"3 need you"** (no known quiet switch, or the uninstaller is a known interactive one). The 3 are ordered **last** so the unattended part runs first and the user is only needed at the end — and the copy says so: *"Start now and walk away. We'll need you for 3 apps at the end (~2 min)."*
   - Detects running apps among the 12 and offers "Close them first" (graceful close, then ask before killing).
   - Options, defaults shown: **Create restore point** (on), **Scan for leftovers after** (on), **Continue on failure** (on), **Concurrency: 1** (MSI only allows one at a time anyway; parallelism for non-MSI is a hidden setting, not a v1 knob).
   - One **"Start uninstalling"** button → **one** UAC prompt for the whole queue.
5. **Running.** A queue view: each app a row with state (queued → uninstalling → done / failed / waiting for you), elapsed time, and a log disclosure. Per-row **Skip**; global **Pause after current**. The window can be minimized; the taskbar button shows progress (ITaskbarList3) and a Windows toast fires when it needs the user or finishes. When an interactive uninstaller opens, VibeTree brings it to the front and its own row reads *"Waiting for you — finish the Adobe uninstaller window."*
6. **Leftovers.** After the queue, the leftover scan runs automatically (folders in Program Files / AppData / ProgramData, registry keys, services, scheduled tasks, start-menu shortcuts that match the removed apps). Results grouped by app with a **confidence** label (High / Medium / Low, à la Bulk Crap Uninstaller). High marked Suggested (staged in one click via "Stage high-confidence"), Medium unmarked, Low hidden behind "Show low-confidence". These land in Reclaim as Recoverable (files → holding area; registry → exported .reg backup before removal).
7. **Done.** Summary: *"Removed 11 of 12 apps · 36.1 GB freed · 1 failed (log)"* with a "Retry failed" action. Leftovers summary and a single "Clean 2.3 GB of leftovers" button.

---

## 3. Visualization

### Verdict

**Squarified treemap, flat fills, nested directory headers, colour by file category, 3 visible levels.** No sunburst, no icicle in v1.

### Why treemap over sunburst / icicle

- **Area reads size; angle doesn't.** Treemaps use the full rectangle and humans compare areas of rectangles far better than arc segments of a ring, especially at the outer rings where the sunburst wastes space and slivers become unclickable. DaisyDisk's sunburst is beautiful marketing; for a power user scanning a 2 TB drive, it's slower.
- **Icicle** is excellent for depth but wastes the width on shallow levels; it's a good *later* alternative view (v2), not the default.
- **Squarified** (Bruls et al.) keeps aspect ratios near 1, which is what makes blocks clickable and labelable. Slice-and-dice produces the stripy mess people associate with bad treemaps.

### Flat vs cushion

**Flat.** Cushion shading (WinDirStat 2003) was a hack to show hierarchy when there were no gaps or headers. Its cost: every block looks like a lumpy pillow, colours get muddy, and labels sit on gradients. We show hierarchy with **gaps and headers** instead:

- 1 px gap between siblings, 3 px inset between a directory and its children.
- **Directory header band** (SpaceSniffer's best idea): any directory block ≥ 120×48 px gets a 18 px band at its top with name + size in 12 px Segoe UI Variable, on a slightly darker tint of the parent surface. Children sit beneath the band.
- Depth is encoded by a subtle lightness step (+4% L per level in dark mode), not by shading.

### Making it legible rather than a mosaic

1. **Depth cap: 3 visible levels below the current root.** Deeper structure collapses into its directory block (coloured by the dominant category inside it, at reduced saturation). Zoom to go deeper.
2. **Small-item aggregation:** files whose block would be < 6×6 px merge into one "312 small files · 1.8 GB" block per directory, neutral grey. Without this the map is noise.
3. **Labels only where they fit:** file block label (name, then size on a second line) appears when the block is ≥ 64×28 px; size alone at ≥ 40×18; nothing below that. Labels truncate with an ellipsis in the middle for paths and end for names.
4. **Muted palette** (see §4). Saturated rainbow is the #1 treemap slop tell.
5. **Hover:** highlights the hovered block with a 1 px outline and lightly outlines its ancestor chain; a compact tooltip after 300 ms: name, size, % of parent, file count, modified, path (mono).
6. **Selection:** 2 px outline in the system accent colour. Non-selected blocks are *not* dimmed by default (dimming makes the map look broken); dimming happens only in **focus mode** (`F`), which greys everything outside the selected subtree.
7. **Free space is not in the treemap.** It's in the volume bar above the map. Mixing "free" into the treemap confuses "what can I delete".

### Colour strategy

**Default: by file category, 8 hues max.** Categories: Video, Images, Audio, Documents, Archives & disk images, Code & dev, Apps & system, Other. Category answers the first question ("what *kind* of stuff is this?") and maps cleanly to what people actually delete.

Alternative colourings are **lenses**, a segmented control in the map toolbar (`1`–`4`):

| Lens | Encoding | Why it's a lens, not the default |
|---|---|---|
| **Category** (default) | 8 muted categorical hues | Most universally useful first read. |
| **Age** | Single-hue sequential (recent = light, untouched for years = deep) | Great for "what's stale", useless as a first impression. |
| **Change** | Diverging: grew = warm, shrank = cool, unchanged = neutral grey. Requires a comparison snapshot. | Only meaningful with History. |
| **Reclaim** | Everything neutral grey except reclaimable items, which are shown in their tier colour with a fine hatch; staged items solid. | Answers "where's the low-hanging fruit" visually; ties the map to Cleanup. |

Never colour by "risk" by default: a map that's half red trains users to ignore red.

### Tree ↔ treemap sync

One selection model, one focus model, owned by the core — the views are projections.

- **Click a block** → selects it; tree expands to reveal and scrolls it into view (centered, animated 150 ms).
- **Select a tree row** → treemap outlines that block; if it's beyond the current depth cap or outside the current zoom root, the map **does not** re-root automatically (that's disorienting) — it outlines the nearest visible ancestor and shows a "Zoom to selection (Enter)" chip.
- **Hover a tree row** → previews the block outline in the map (no selection change). Hover a block → highlights the tree row if visible.
- **Zoom:** `Enter` / double-click re-roots the treemap at the selected directory (200 ms rect interpolation from old to new layout). Breadcrumb above the map (`C: › Users › <user> › AppData › Local`); click any crumb to go up. `Backspace` / `Alt+↑` goes up one level. The tree never re-roots — it keeps full context.
- **Filter** (search bar in Disk) applies to both: the tree shows only matching rows plus their ancestors; the map greys non-matching area to 20% and keeps layout stable (no re-layout on every keystroke).
- **Pane split:** tree 42% / map 58% default, draggable splitter, `Ctrl+\` toggles map-only / tree-only / split.

### Tree table details

Columns: Name (disclosure + 8 px category colour chip + name), **Size** (right-aligned, mono, tabular), **% of parent** (with a 3 px neutral inline bar behind the number — one bar, grey, not a gradient), Files, Modified. Optional via column picker: size on disk, allocated, owner, attributes, extension, last accessed. Logical vs on-disk size is a global toggle in the status bar (compressed/sparse files and cluster slack matter to power users).

---

## 4. Visual direction

### The feel, in three borrowings

1. **Linear** — *restraint and keyboard-first density.* Borrow: near-monochrome chrome where colour is reserved for data and state; tiny status glyphs instead of chips with backgrounds; `G`-prefix navigation; everything has a shortcut shown in its tooltip and in the palette. Do **not** borrow its purple.
2. **DaisyDisk** — *the collector.* Borrow: the gesture of dragging/marking things into a running "to delete" area whose total climbs as you go, reviewed and committed once. Reclaim is DaisyDisk's collector generalized to caches and apps. Do **not** borrow the sunburst.
3. **Raycast** — *the action panel.* Borrow: on any selected item, `Ctrl+K` opens a list of every action for *that item* with shortcuts, filterable by typing; the same palette handles global commands when nothing is selected. Instant, acrylic, centered, one input.

Substance (not look) borrowed from: **Bulk Crap Uninstaller** (quiet-switch detection, leftover confidence scoring, junk-after-uninstall), **SpaceSniffer** (nested directory headers in the treemap), **WizTree** (MFT reading; the bar for speed). Explicitly *not* borrowed: **TreeSize's ribbon** (the Office-2010 ribbon is the single biggest "enterprise clunk" tell in this category), **CleanMyMac's** illustrated hero screens and giant scan button (charming on Mac, condescending to a developer).

### Palette

Interactive accent = **the user's Windows system accent colour** (buttons, focus rings, selection outline, toggles). This is what makes it feel native on Windows 11 and keeps us out of the data palette's way. Brand colour lives only in the app icon.

Neutrals follow Windows 11 Fluent tokens (via the platform's brushes where available, hex here for mockups):

| Token | Dark | Light |
|---|---|---|
| Base (Mica fallback) | `#202020` | `#F3F3F3` |
| Content layer | `#272727` (≈ `LayerFillColorDefault` on Mica) | `#FBFBFB` |
| Raised (flyout/drawer, behind acrylic) | `#2C2C2C` | `#FFFFFF` |
| Stroke subtle | `#FFFFFF` @ 8% | `#000000` @ 6% |
| Text primary | `#FFFFFF` @ 100% | `#1B1B1B` |
| Text secondary | `#FFFFFF` @ 72% | `#5F5F5F` |
| Text tertiary / disabled | `#FFFFFF` @ 46% | `#8A8A8A` |

**Data palette (category)** — muted, similar lightness so no category shouts; validate for CVD and contrast in both themes before locking.

| Category | Dark | Light |
|---|---|---|
| Video | `#C98A7E` coral | `#B66A5C` |
| Images | `#CFAE6E` ochre | `#A88638` |
| Audio | `#B691C2` mauve | `#8F6A9E` |
| Documents | `#7FA6D3` steel blue | `#4F7DB3` |
| Archives & disk images | `#A79A82` taupe | `#857760` |
| Code & dev | `#72B2A4` sage | `#3F8A7B` |
| Apps & system | `#8D93A0` slate | `#6A707E` |
| Other / small files | `#5D6068` | `#B4B7BD` |

**Semantic** (state, never data): Warning/Permanent `#E3A33F`, Error `#E06C6C` (errors and failures only — never "big file"), Success uses the system accent or a neutral check, not green-everywhere. Tier badges always pair glyph + word.

### Typography

- **UI: Segoe UI Variable** (system font on Windows 11; optical sizing is automatic). Weights: Regular 400 and Semibold 600 only. No Bold, no Light, no italics (Fluent guidance; also correct taste).
- **Data: Cascadia Mono** for paths, sizes, commands, and anything columnar. Ships with Windows Terminal but not with Windows itself → **bundle it** (SIL OFL). Mono for numbers gives guaranteed tabular alignment and visually separates *data* from *UI*.
- Ramp (effective px): Caption 12/16 · Body 13/18 (tables, dense lists) · Body 14/20 (prose, forms) · Subtitle 20/28 Semibold (section titles) · Title 28/36 Semibold (empty states only). Floors per Microsoft: nothing below 12 px Regular.
- Sentence case everywhere. No ALL-CAPS section labels.
- Sizes formatted to 3 significant figures (`12.4 GB`, `896 MB`, `4.07 GB`), binary units labeled honestly (GB means GiB as Windows does; offer "GiB/GB" pedantry toggle in settings, default to match Explorer).

### Density

Power-user tool → **compact by default**. Table rows 28 px (comfortable 32 px option; dense 24 px option). Toolbars 40 px. 8 px spacing grid, 4 px half-steps inside controls. Corner radius: 4 px controls, 8 px drawers/flyouts/window (Fluent). One border style (1 px subtle stroke) and it appears only where two same-colour surfaces meet. Target: on a 1440×900 window the tree shows ≥ 24 rows.

### Iconography

- **Segoe Fluent Icons** for all UI chrome (system font on Win11 — native look, zero assets). Regular weight, 16 px in toolbars, 20 px in the rail.
- **Real app icons** (extracted from exe/package) in the Apps table — that's the information.
- **No per-file shell icons in the disk tree.** They're noisy and slow to load at scale; the 8 px category colour chip doubles as the treemap legend. Folders get a single neutral folder glyph.
- No emoji anywhere. No illustrated mascots. Empty states are one sentence and one button.

### Motion

Fluent timing: 150 ms for hover/press/selection, 200–250 ms for layout (treemap zoom, drawer open), decelerate easing. Nothing bounces. Numbers count up only for the Reclaim tray total (≤ 400 ms) — the one place a tiny moment of delight is earned. Respect "Animation effects: off" — everything becomes instant.

### Light / dark, Mica, acrylic

- Follow system theme by default; manual override in settings. Design and mock **both**; dark is the hero screenshot, light must be equally finished (most "dark-first" apps ship a neglected light mode — a tell).
- **Mica** as the single base layer (title bar + rail + status bar show it). Content panes (tree, map, tables) sit on one **content layer** (`LayerFillColorDefault`). That's the whole layer system — two layers, per Microsoft's guidance. Never Mica on individual controls; never more than one backdrop.
- **Acrylic** only on transient surfaces: command palette, context menus, flyouts, tooltips.
- The treemap canvas is **opaque** (content layer colour) — data never sits on a translucent surface.

### Stack dependency (flag, don't design around)

Mica, acrylic, Segoe Fluent Icons, the native title bar, and the Win11 context menu are trivial in WinUI 3, available in Tauri (via window-vibrancy / custom title bar), and hard in immediate-mode Rust UIs. The UI framework decision should be made knowing this direction; this doc assumes the look is achievable and does not water it down.

### Slop tells — do not ship any of these

- Gradient hero cards, glassmorphism stacks, glow shadows.
- A "dashboard" of KPI tiles ("Junk found: 12.4 GB", "Health score: 82") on the landing screen. **Never a health score.**
- Rainbow / fully saturated treemaps; cushion-shaded pillows.
- Emoji icons, illustrated mascots, confetti, "🎉 You freed 40 GB!" copy.
- Giant circular "SCAN" button.
- Cards inside cards inside panels inside a window — 12 nested borders. One border style, used only where needed.
- Pills/chips with coloured backgrounds for every status; coloured left-border "accent" strips on cards.
- ALL-CAPS tracked-out section headers; centered body text.
- Donut charts for type breakdown (use a sorted horizontal bar list).
- Modal confirmation per item; "Are you sure?" followed by "Are you really sure?".
- Spinners over content that already exists.
- Fake precision ("Last used: 47 days, 3 hours ago") from heuristic data.
- Upsell banners, "Pro" badges sprinkled through the UI, and "registry cleaner" anything.
- A neglected light mode.

---

## 5. Power-user affordances

### Keyboard model

Everything is reachable without a mouse; every shortcut is shown in tooltips and in the palette.

| Keys | Action |
|---|---|
| `Ctrl+K` | Command palette (global) / action panel (when an item is selected) |
| `G` then `D` / `C` / `A` / `H` | Go to Disk / Cleanup / Apps / History |
| `Ctrl+F` or `/` | Focus filter bar in current view |
| `↑ ↓` / `← →` | Move / collapse-expand in tree; in treemap, `←→↑↓` move between sibling blocks spatially |
| `Enter` | Zoom treemap into selected directory (Disk), open details (elsewhere) |
| `Backspace` / `Alt+↑` | Zoom out one level |
| `Space` | **Stage / unstage for Reclaim** (works in every section) |
| `Delete` | Also stages — **never deletes directly.** Deletion only happens at commit. |
| `Ctrl+Enter` | Review & commit Reclaim |
| `Ctrl+Z` | Undo last commit's Recoverable items (within the hold window) |
| `1`–`4` | Map lens: Category / Age / Change / Reclaim |
| `F` | Focus mode in map |
| `F5` / `Shift+F5` | Rescan selected folder / rescan whole target |
| `Ctrl+E` | Reveal in Explorer |
| `Ctrl+Shift+C` / `Ctrl+Alt+C` | Copy path / copy as table row (name, size, path) |
| `Ctrl+T` | Open terminal at selected folder (Windows Terminal if present) |
| `Ctrl+\` | Cycle split / tree-only / map-only |
| `Ctrl+I` | Toggle inspector |
| `?` | Shortcut sheet overlay |

### Command palette

One input, acrylic, centered, 640 px wide. Results are mixed and typed: **commands** ("Compare with last week", "Scan D:", "Export CSV"), **paths** (fuzzy-match against the scan index — jump straight to `node_modules` in any project), **apps** ("uninstall Teams"), **rule packs**, **settings**. Each result shows its shortcut on the right. With an item selected, the palette opens scoped to that item's actions first.

### Filter syntax (Disk search bar)

Plain text matches names; structured tokens for power users, with autocomplete:
`ext:mp4,mkv size:>1GB modified:<2024-01-01 accessed:>1y path:node_modules owner:alice type:video dup:yes`
Saved filters appear as chips under the bar and in the palette. The same syntax powers custom Cleanup rules and the CLI.

### Right-click (any item, any section)

Grouped, ≤ 12 items, with shortcuts shown: **Open** · **Reveal in Explorer** · **Open terminal here** · **Open in VS Code** (only if detected) — separator — **Add to Reclaim** · **Find duplicates in here** · **Show growth history** — separator — **Copy path** · **Copy as…** — separator — **Rescan** · **Exclude from scans** · **Properties**. The Windows shell context menu is available as a submenu ("More Windows options") rather than being merged in — merging it imports every third-party shell extension's clutter.

### Explorer integration

"**Analyze with VibeTree**" on folders, drives and folder background; opens (or focuses) VibeTree scanning that path.

**Build constraint — verify before committing:** the Windows 11 *top-level* context menu requires an `IExplorerCommand` handler and **package identity** (MSIX, or a sparse package for an unpackaged installer). Without it, the entry lands under "Show more options", which nobody uses. Decide packaging with this in mind. Also register an "App Paths" entry so `Win+R → vibetree` works.

### CLI

Same engine, same rule packs, same filter syntax. Ships as `vibetree.exe` alongside the GUI.

```
vibetree scan C:\ [--json] [--snapshot name]
vibetree top C:\ --n 50 --filter "ext:mp4 size:>1GB"
vibetree diff last-week now --json
vibetree cleanup --pack dev --dry-run          # lists what would go, with tiers
vibetree cleanup --pack dev --yes              # requires explicit --yes
vibetree apps list --sort size --json
vibetree uninstall <id>... --quiet --yes       # silent-capable apps only
vibetree open D:\Projects                      # opens the GUI on a path
```

Machine-readable `--json` everywhere; stable exit codes; no colour when piped. Scheduled scans are just Task Scheduler entries invoking the CLI — visible and editable in History › Schedules, so there's no hidden daemon.

---

## 6. What not to build in v1

- **Sunburst / icicle / 3D views.** One great treemap beats three okay visualizations.
- **A health score, "PC optimizer" framing, or a registry cleaner.** Ever. Registry "cleaning" is snake oil and it would poison the product's credibility with exactly the audience it targets.
- **Auto-clean / "smart" scheduled deletion.** Scheduled *scans* yes, scheduled *deletion* no. Unattended deletion is how a tool earns a reputation for eating someone's thesis.
- **Cloud storage analysis** (OneDrive placeholders are handled correctly — logical vs on-disk — but no cloud API integration).
- **Multi-machine / network aggregation dashboards.** Scan a share, yes; fleet reporting, no.
- **Rich report exports** (PDF, styled Excel). CSV and JSON only.
- **Browser cleaning beyond Chrome, Edge, Firefox** (and Brave via Chromium paths). No cookie/history clearing — that's a privacy tool, not a space tool.
- **Parallel non-MSI uninstall** as a user-facing knob. Serial is reliable; parallel is a v2 experiment.
- **Plugin system, custom themes.** Light/dark/system is enough.
- **File preview pane.** Reveal in Explorer / open is enough.
- **AI "what should I delete?" suggestions.** The rule packs, staleness, and rebuild commands are the intelligence — explainable and deterministic.
- **Owner stats beyond a simple table.** Ship it (it's in scope and cheap from the MFT), but don't design a view around it.

### The one thing that makes someone switch

**Reclaim: mark space anywhere — files, dev caches, system junk, whole apps — then review once, elevate once, and let it run unattended, with honest undo.** WizTree has speed and no uninstaller. TreeSize has features and no flow. Bulk Crap Uninstaller has the queue and no disk view. Nobody combines "here's what's eating your disk" with "here's how to get it back, in one pass, safely" — and nobody shows a developer the rebuild command next to their 9-month-stale `node_modules`. That combination is the product.

---

## 7. Screens for the mockups

Design canvas: 1440×900 window, Windows 11 frame, 100% scale. Persistent chrome in every main screen: **title bar 48 px** (app glyph, scan target pill, centered command bar 480 px, Reclaim tray button, caption buttons), **left rail 56 px**, **status bar 28 px**. Content area is therefore ~1384×824. Default theme dark unless stated.

**1. First launch — drive picker (empty Disk view).**
Content area centered column, 880 px max width, top-aligned at 96 px. Title 28 px Semibold "Choose what to scan". Below, a row of volume cards (each 200×112 px): drive letter + label, file system, a 6 px used/free bar, "476 GB · 61 GB free", and a "Fast scan" tag for NTFS. C: card has focus ring. Under the cards, 14 px secondary text explaining admin/MFT in one sentence, primary button "Scan C:" with `Enter` hint, link "Scan without admin". Below a divider: "Network location…", "Choose folder…" rows, and "Recent" list (empty on first launch, hidden). No illustration.

**2. Scan in progress — walk path (network share) with progressive results.**
Split view already in place. Toolbar shows target and an inline determinate-ish progress line (files counted, bytes, items/s, elapsed, `Esc` to stop). Tree on left: top-level folders listed, sizes in muted `≥ 12.4 GB` form for unsettled rows, settled rows in full weight. Treemap on right: resolved blocks coloured, unresolved blocks hatched with "counting…" labels. Inspector panel (right, 320 px) shows "Largest so far" top-10 list updating. Status bar: "Scanning \\nas\media · 412,880 files".

**3. Disk › Map — the hero (dark).**
Sub-tab strip 40 px under title bar: Map · Largest · Types · Age · Owners · Duplicates (Map active). Under it, map toolbar 40 px: filter bar (left, 360 px), lens segmented control Category/Age/Change/Reclaim (center-right), split toggle. Volume bar (8 px tall, full width) shows used/free and reclaimable-hatched. Left 42%: tree table with Name / Size / % of parent / Files / Modified, auto-expanded along `Users › alex › AppData › Local`, one row selected. Right 58%: breadcrumb (28 px) then squarified flat treemap with directory header bands, 3 levels deep, labels where they fit, the selected block outlined in accent. Reclaim tray shows "Reclaim · 41.3 GB · 23".

**4. Disk › Map — light mode.** Same as 3, light theme. Proves the palette and Mica tint hold up.

**5. Treemap zoomed + hover + Age lens.**
Map-only layout (`Ctrl+\`), zoomed into `D:\Projects`; breadcrumb shows path. Age lens active: single-hue sequential, legend strip at bottom-left of the map (Today → 3 y+). Pointer hovering a `node_modules` block: tooltip card (acrylic) with name, size, % of parent, files, modified, path in mono, and "Space to add to Reclaim". Focus-mode variant optional.

**6. Disk › Largest files with filter syntax.**
Filter bar contains `size:>1GB modified:<2025-01-01` with token highlighting and an autocomplete flyout open. Full-width table (no map): category chip, name, size, path (mono, middle-truncated), modified, accessed, tier badge (Recoverable). Several rows checked (= staged); sticky footer shows the running subtotal "7 files staged · 48.2 GB" and the Reclaim tray count reflects it.

**7. Disk › Types.**
Left 50%: sorted horizontal bar list of categories (bar length = size, label inside/outside, size + count right-aligned in mono). Selecting a category expands to its top extensions. Right 50%: a table of the largest files in the selected category/extension. No donut.

**8. Disk › Duplicates.**
Groups list: each group a header row (file name, size each, count, wasted bytes) with child rows per copy (path in mono, modified). Auto-select rule chip bar at top ("Keep newest", "Keep in Projects", "Keep shortest path") applies checks (= stages the other copies); the kept copy shows a "Keep" label, never a checkbox. Footer subtotal: "212 duplicates staged · 14.6 GB".

**9. Cleanup — overview.**
Header: one line "Found 186 GB reclaimable on C:" + stacked volume bar. Below, a single grouped list (not tiles): packs System, Browsers, Developer, AI models, Temp & logs; each row has checkbox, name, one-line description, size (mono), item count, tier badge, chevron. Developer row expanded showing kinds (node_modules 41 GB, Python venvs 9 GB, Cargo target 22 GB, package caches 18 GB, WSL/Docker 60 GB, AI models 92 GB). Right inspector (320 px) explains the focused row: what it is, what deleting costs, rebuild/re-download note.

**10. Cleanup › Developer › node_modules (by project).**
Table grouped by project: project name, path (mono), size, last touched, git state glyph+text, rebuild command (mono, muted, e.g. `npm install`). Stale projects carry a "Suggested" marker; group header has "Stage suggested (31 · 118 GB)"; a few rows checked to show the staged state. Top of table: staleness filter chips ("Untouched 90 d+", "No git remote", "All"). WSL/Docker row in the same section shows **Compact** button instead of a checkbox, with "Stops WSL and Docker Desktop" helper text.

**11. Apps — installed apps table.**
Preset chips row (Largest · Unused 6 mo+ · Recently installed · Store apps · Show system components toggle). Table: checkbox, real icon, name, publisher, size, installed, last used (`~8 mo ago`, tooltip on evidence), source, uninstall-mode glyph (silent / needs you / unknown). Sorted by size × unused. 12 rows checked (= staged); sticky footer "12 apps staged · 38.4 GB" + "Uninstall now…".

**12. Apps — uninstall pre-flight.**
Centered panel 720 px wide (in-content, not a modal over a dimmed app). Two groups: "9 will run silently" (compact rows: icon, name, size) and "3 need you — scheduled last" (with the reason each). Running-apps warning row ("Slack and Spotify are running — Close them first"). Options as checkbox rows with defaults (restore point, leftover scan, continue on failure). Estimated time. Primary "Start uninstalling" with UAC shield glyph; secondary "Back".

**13. Apps — uninstall queue running.**
Full content area queue: rows with icon, name, state (done ✓ / uninstalling with determinate or indeterminate bar / queued / waiting for you / failed), elapsed, Skip, log disclosure (one expanded, showing mono log lines). Header: "Uninstalling 5 of 12 · ~6 min left" with Pause-after-current. One row in "Waiting for you — finish the Adobe uninstaller window" state with "Bring to front".

**14. Apps — complete + leftovers.**
Summary line: "Removed 11 of 12 apps · 36.1 GB freed · 1 failed" (failed row with Retry + log). Below, leftovers grouped by app; each item: type glyph (folder / registry key / service / task / shortcut), path (mono), size, confidence (High/Medium/Low). High marked Suggested; "Stage high-confidence (2.3 GB)" button. Footer button "Clean leftovers now" commits just these (Recoverable — files to holding area, registry exported to .reg first).

**15. Reclaim drawer + review.**
Right drawer 400 px over content (acrylic edge, content layer body): staged items grouped by tier (Rebuildable / Recoverable / Permanent), each group collapsible with subtotal; item rows show source section glyph (Disk / Cleanup / Apps), name, size, remove (×). Bottom: total "41.3 GB · 23 items", inline line "2 of 23 items can't be undone" listing them, restore-point checkbox, primary "Reclaim 41.3 GB" (`Ctrl+Enter`).

**16. Post-commit — result, undo, held items.**
Toast bottom-right: "Freed 38.2 GB · 4.1 GB held until Oct 31 · Undo". Drawer in result state: per-item outcome, "3 skipped — in use by Code.exe · Retry". Second frame: History › Held items list with Restore / Purge now per batch.

**17. History › Compare ("what grew since last week").**
Top: two snapshot pickers ("Oct 17, 09:00" vs "Now") and a one-line delta "+23.4 GB net · 1,204 items grew · 312 new". Left: tree in diff mode — Δ size column (signed, mono, warm/cool text colour), sorted by growth, new items tagged "new". Right: treemap with Change lens (diverging warm/cool, unchanged grey). Below the pickers, a small sparkline of total used space across all snapshots.

**18. Command palette + action panel.**
Two frames over screen 3. (a) Global: acrylic palette 640 px, query "node_m", mixed results — paths from the scan index, "Cleanup › Developer › node_modules", command "Find stale node_modules" — shortcuts right-aligned. (b) Scoped: a folder selected, `Ctrl+K` shows its actions (Add to Reclaim · Reveal in Explorer · Open terminal here · Find duplicates in here · Show growth history · Exclude from scans), each with shortcut.

**19. Explorer context menu + right-click menu.**
(a) Windows 11 Explorer right-click on a folder showing "Analyze with VibeTree" in the top-level menu with the app glyph. (b) VibeTree's own right-click menu on a treemap block, acrylic, grouped as in §5, "More Windows options" submenu at the bottom.

**20. Settings › Scans & schedules.**
Standard Fluent settings layout inside the content area (single column, 880 px max): Scan behaviour (rescan on open, MFT when available, follow junctions off), Exclusions (path list with add/remove), Schedules (list of Task Scheduler entries: target, cadence, keep-N-snapshots, edit), Integration (Explorer menu, CLI on PATH), Appearance (theme, density, size units). Shows that even settings avoid card-in-card.

---

*Sources consulted: Microsoft Learn — Mica material (layering, base + content layer, one backdrop rule) and Windows typography (Segoe UI Variable, type ramp, 12 px/14 px floors); WinDirStat 2.x release notes (MFT scanning, duplicates, dark mode added 2024–2026) for the competitive bar. Other product references (DaisyDisk, WizTree, TreeSize, SpaceSniffer, Bulk Crap Uninstaller, Revo, CleanMyMac, Raycast, Linear) are from direct product familiarity.*
