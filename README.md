<p align="center">
  <img src="docs/images/header.png" alt="VibeTree: see where your disk space went, and get it back without breaking anything" width="100%">
</p>

<p align="center">
  <a href="https://github.com/austingregoryus/VibeTree/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/austingregoryus/VibeTree?style=flat-square&color=4CC2FF"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-72B2A4?style=flat-square"></a>
  <img alt="Windows 10 and 11, x64" src="https://img.shields.io/badge/Windows-10%20%7C%2011-C98A7E?style=flat-square">
</p>

# VibeTree

A fast disk analyzer and cleaner for Windows. It shows what fills a drive, explains it in plain words, and helps you get the space back without deleting anything you didn't choose.

Rust core, Tauri 2 shell, Svelte 5 UI. Windows 10 and 11, x64, NTFS.

![The Disk view: a folder tree beside a treemap coloured by file type](docs/images/disk.png)

## Download

Get the installer from the [latest release](https://github.com/austingregoryus/VibeTree/releases/latest) (`VibeTree_<version>_x64-setup.exe`). It installs for all users, so it asks for administrator rights once.

The installer isn't code-signed yet, so Windows SmartScreen may warn about an unknown publisher. Choose **More info**, then **Run anyway**, or build it yourself from source (see [Building](#building)).

> [!WARNING]
> **You are responsible for what you remove.** VibeTree moves files to the Recycle Bin, deletes caches and build folders, runs uninstallers, removes registry entries, merges files into hard links and compresses folders. Some of these can't be undone.
>
> - Check every item in each confirmation before you approve it. VibeTree only suggests; you decide.
> - The project is early. A rule, a size or a suggestion can be wrong for your machine.
> - Keep backups of anything you can't replace, and make a restore point before large cleanups.
> - VibeTree is provided as is, without warranty of any kind. Its authors and contributors aren't liable for lost data, broken programs or any other damage from using it. See [Disclaimer](#disclaimer) and the [MIT license](LICENSE).

## What it does

**Disk**
- Scans a folder, or a whole NTFS drive by reading its file table (a full 2 TB drive takes about 20 to 35 seconds with administrator rights).
- Tree, treemap (coloured by type or age), largest files, type and age breakdowns, and search.
- **What grew:** compares the scan with earlier scans of the same drive and shows where space went since then.
- **Duplicates:** finds identical files by size and then by full-content hash, and identical folders. You can send extra copies to the Recycle Bin, or merge them into NTFS hard links.
- Opens on the last scan straight away. That copy is for looking only: small files are left out, and nothing can be removed until you scan again.
- Hard links, compressed and sparse files, cloud placeholders and links are counted the way Windows allocates them, so totals match the drive.

**Cleanup**
- **Free up space:** say how much you need, and VibeTree picks what you would miss least: caches first, then build folders of projects nobody has touched for three months, then compression and OneDrive. Anything gone for good, big to download again or still in use is listed but never picked for you. Things that sit inside one another are counted once, and everything goes through one review. `vt plan --free 30G` prints the same plan and removes nothing.
- Over 60 rules for developer caches (npm, pip, uv, Cargo, NuGet, Gradle, Go and others), AI model caches, browser and app caches, temp files, crash dumps and Windows Update leftovers. Each rule says what it removes, what that costs you, and whether it needs administrator rights.
- Project build folders (`node_modules`, `target`, `bin/obj` and others) found by the scan.
- Suggestions from the scan: old installers and archives already extracted, folders worth NTFS-compressing, OneDrive files that can be made online-only, and an explanation of system space (hibernation file, reserved storage, WSL and Docker disks) with the steps to reclaim it. For WSL and Docker disks, VibeTree reads the image and says about how much compacting it would give back, which is often far less than its size.

**Apps**
- Installed programs with their size, last-used evidence and the exact uninstall command. Uninstall several in one queue.
- **Leftovers:** app-data folders that no installed program uses and that haven't changed in months.
- **Broken entries:** registry entries (uninstall keys, Run keys, App Paths and file associations) that point to programs that no longer exist. Each removal writes a `.reg` backup first.

**Speed**
- A read-only view of what is using the processor, memory and disk, grouped by app, with findings that explain likely slowdowns. See [Speed view](#speed-view) below.

## Screenshots

These use the sample data the UI shows when it runs in a browser, so the names and sizes are made up.

<table>
  <tr>
    <td width="50%"><img src="docs/images/cleanup.png" alt="Cleanup: rules grouped by kind, each saying what it removes and what that costs"><br><sub><b>Cleanup.</b> Each rule says what it is, what you give up, and exactly how VibeTree removes it.</sub></td>
    <td width="50%"><img src="docs/images/dupes.png" alt="Duplicates: groups of identical files with keep and merge choices"><br><sub><b>Duplicates.</b> Identical files grouped, with keep-newest, keep-oldest and hard-link merge.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/apps.png" alt="Apps: installed programs with size, last use and how they uninstall"><br><sub><b>Apps.</b> Size, last-used evidence and the uninstall command for every program.</sub></td>
    <td width="50%"><img src="docs/images/speed.png" alt="Speed: processor, memory and disk use grouped by app"><br><sub><b>Speed.</b> A read-only look at what is using the processor, memory and disk.</sub></td>
  </tr>
</table>

## Safety model

- Nothing is removed without a confirmation that lists exactly what will be removed.
- Files and folders go to the Recycle Bin wherever there is one. Shares, mapped network drives and USB sticks have none: VibeTree says so and asks before it deletes anything there for good.
- Windows itself, whole drives, account folders and boot files are refused, whatever is selected.
- The UI passes the backend only ids from the current scan, never paths. The backend looks up each target itself and re-checks it right before acting, and refuses if it changed.
- Deletion and compression never follow junctions or symbolic links.
- Administrator work runs in a separate helper after a UAC prompt, and the helper shows its own confirmation. See [How elevation works](#how-elevation-works).
- No telemetry and no network access. The only thing VibeTree writes about you is a local log with counts and timings, never file names. See [Logs](#logs).

## Building

You need Windows 10 or 11 (x64), [Rust](https://rustup.rs) (stable, MSVC toolchain), Node.js 20 or newer, the Visual Studio C++ build tools, and the WebView2 runtime (already part of Windows 11).

```bash
cd app
npm install
npx tauri dev      # run the app
npx tauri build    # installer in target/release/bundle/nsis
```

`npm run dev` on its own serves the UI at http://localhost:5174 against labelled sample data, which is handy for layout work.

Command line:

```bash
cargo run -p vt-cli --release -- scan C:\Windows --top 20
cargo run -p vt-cli --release -- clean
cargo run -p vt-cli --release -- plan --free 30G
cargo run -p vt-cli --release -- apps --top 50
cargo run -p vt-cli --release -- perf 30 --top 20
```

Tests: `cargo test -p vt-core -p vibetree`.

## Layout

| Path | What it is |
|---|---|
| `crates/vt-core` | Everything that touches the disk: the folder walker, the NTFS file-table reader, the tree model, treemap layout, snapshots and history, cleanup rules, the "Free up space" planner, protected places, WSL and Docker disk images, duplicates, leftovers, the registry check, and the installed-apps inventory. Also the process sampler (`perf.rs`) and the slowdown rules (`findings.rs`). No UI code. |
| `crates/vt-cli` | `vt`, a command-line front end to the core. Useful for testing scans without the app. |
| `app/src-tauri` | The desktop app's Rust side: Tauri commands over `vt-core`, plus the elevated helper modes of the same exe. |
| `app/src` | The Svelte UI. `src/lib/mock.js` is a synthetic backend that loads only when the UI runs in a plain browser. |
| `SPEC.md`, `research/`, `docs/` | The original design notes, research and review records. |

## Speed view

The Speed view shows what is using the processor, memory and disk right now, grouped by app, and points out what is likely slowing the PC down. It only reads: it never ends a process or changes a setting. Its buttons only open a Settings page or start a VibeTree scan.

- **Readings.** Once a second while the view is open, it reads every process with one `NtQuerySystemInformation` call, the way Task Manager does. That covers protected processes and other users' processes too, without administrator rights. It also reads processor, memory and commit totals, and three performance counters: pages read back from disk, each physical disk's busy time, and processor speed. Sampling stops a few seconds after you leave the view.
- **Apps.** Processes with the same exe add up to one row, named from the exe's description ("Google Chrome"). Each Service Host process is its own row, named after the services it runs. Memory is the private working set, as Task Manager's Memory column shows it. "Disk & network" is bytes read and written per second, to disk and network together, since Windows counts them as one.
- **Findings.** Fixed rules in `crates/vt-core/src/findings.rs`, with each threshold named at the top of the file and unit-tested. They cover:
  - the processor maxed out;
  - an app using about a whole core or more most of the time;
  - memory nearly full, and worse when Windows is paging it back from disk;
  - commit close to its limit;
  - memory that grows steadily for a minute or more;
  - a disk busy over 90% of the time, naming the apps reading and writing most;
  - a process holding over 50,000 handles;
  - the processor running under 60% of its rated speed while busy;
  - the Windows drive nearly full;
  - power saving turned on;
  - 15 or more programs starting with Windows;
  - more than 7 days since a restart.

  Known Windows maintenance (Defender scans, search indexing, Windows Update, .NET optimization) is labelled "usually temporary" instead of being blamed. Live findings cover the last minute; rules about apps need 10 seconds of readings first.
- **Record a slowdown.** Samples for two minutes, even if you switch views, then shows the findings and per-app averages for that stretch. Start it while the PC feels slow.
- **Startup list.** Programs from the Run keys (yours, all users', and 32-bit) and both Startup folders, with the on/off state Settings and Task Manager keep. Scheduled tasks and services aren't included.
- **Log.** A finished recording logs one line with the number of findings by severity, and no app names.

Not built yet: GPU use per app; Task Manager's startup impact rating (it has no public interface); boot-time records from the event log; and an optional AI summary of a recording.

## Logs

The app keeps a small log at `%LOCALAPPDATA%\VibeTree\vibetree.log`. It records:

- when the app started, and whether as a standard user or administrator;
- every error the UI showed;
- admin helper jobs that failed, with the reason the helper gave;
- panics;
- one summary line per scan (drive, mode, entry count, size, time), cleanup and uninstall batch, plus a line for each item that failed or was skipped.

It never records what a scan found. A folder scan logs only its drive, and every message has its paths replaced with `<path>`, including `/`-style paths. A path ends only at a character a Windows name can't contain, or at a whole error code like ` (os error 5)` with no further path after it, so a name with spaces, commas or brackets is hidden whole. The exception is the app's own job folders under `VibeTree\tmp`, which are kept because they explain helper failures. They must sit in your real `AppData\Local`, or in an app package's redirected copy of it under one of the two places Windows keeps package data. They must match the names the app generates, and be followed by the app's own wording; anything else after them hides the whole path.

Past 1 MiB the log moves to `vibetree.1.log`, replacing the previous one, so the two files stay under about 2 MiB. If that move fails, logging stops at 2 MiB; the log is never truncated.

A window started with "Run as administrator" logs to the admin-only `%ProgramData%\VibeTree` folder instead. Otherwise a program running as you could plant a link at the log's path and redirect the elevated write.

## How elevation works

The app always runs as a standard user, and the user approves administrator rights once per session.

The UI is never elevated. WebView2 always runs its browser process unelevated, so an elevated UI would take commands from a process that anything running as the user can tamper with. (A "restart as administrator" button was tried and removed for this reason.)

The first job that needs administrator rights starts a **broker** through UAC: a hidden copy of the same exe, `--vt-broker <pipe name> <secret> <app pid>`. It stays until the app exits.

- **Pipe:** the broker listens on a named pipe whose random name and secret the app generated for this session. The user may only read and write the pipe, not create instances of it, so nothing else can answer in the broker's place.
- **Who it answers:** only the app process that started it, and only with the secret. The broker holds a handle to that process, so its id can't be reused while the broker runs. The app checks that the pipe's server is this exe.
- **What it runs:** only one of the three helper modes below, with arguments of the right shape. Output folders must be plain names directly in `<LocalAppData>\VibeTree\tmp`, a folder the broker finds through Windows. Job files must be `<outdir>.json` beside them. It starts the mode as a child, which inherits its rights without another prompt, and reports the exit code back over the pipe.
- **What it asks:** cleanup and uninstall jobs change the system, so the broker first shows its own Yes/No dialog. The dialog lists the rules or programs named in the job file, after checking the file's hash. A fast scan only reads, so it runs without asking. Programs running as the user can't press the dialog's buttons, because Windows doesn't let a standard process send input to an administrator's window.

What this doesn't stop: a program running as the user can tamper with the VibeTree window itself and start fast scans with it, which reveal file names across the drive. It can also ask for a cleanup or uninstall, but the user sees exactly what in the dialog. Microsoft doesn't treat UAC as a security boundary against code that already runs as the user.

The three helper modes:

- `--vt-fast-scan <letter> <outdir>` reads the NTFS file table and writes a snapshot.
- `--vt-clean <jobs.json> <sha256> <outdir>` runs the administrator cleanup rules (Windows temp, update downloads, old drivers, component store).
- `--vt-uninstall <jobs.json> <sha256> <outdir>` uninstalls machine-wide apps one at a time.

The job files carry rule ids or app ids only. The elevated side looks up every path and command itself, so nothing the unelevated process writes decides what runs elevated. It also refuses a job file whose hash doesn't match the one on its command line, so the file can't be swapped after it was checked.

If the UI is started with "Run as administrator" anyway, it uses no broker: the fast scan reads the drive directly, and the helper modes run as its children without the dialog. The UI's job files then go in `%ProgramData%\VibeTree`, a folder it creates so that only SYSTEM and Administrators can change it.

The helper writes only inside `<outdir>`, which it creates with an ACL that lets the user read and delete but not create files. Before creating it, the helper walks down from the drive root one folder at a time. It opens each folder by name relative to the handle of the one above (`NtCreateFile`), never following a link at that name, so no path string is resolved twice. It refuses if any folder is a junction or symlink, and holds them all open without delete sharing. It creates `<outdir>` the same way, relative to its held parent, then re-checks every held folder for links. While those handles are open, none of the folders can be renamed or replaced, so a junction can't be swapped in partway.

The check looks for links rather than comparing the folder's final path with the stated one. Windows redirects AppData for processes running inside an app package (to `…\Packages\<name>\LocalCache`), which changes the final path without any link the user could have planted. VibeTree started from inside another packaged app, such as a terminal hosted by a Store app, runs that way.

When a helper mode fails, it prints the reason to stderr. The broker forwards that line over the pipe, and the app adds it to the error it shows. It resolves Windows folders through Windows itself rather than `%SystemRoot%`-style variables, and it starts tools by their full System32 path.

Deletion never follows links. The folder being emptied must not be a junction or symlink, and links inside are unlinked rather than entered. Each folder is held open without delete sharing while its contents go, so a junction can't be swapped in partway. The elevated helper also requires each folder's real path to equal its stated path.

## Known limits

- A folder scan counts a hard-linked file once per name, so a folder scan of `C:\` overstates WinSxS. The fast scan counts each file once.
- The fast scan needs NTFS and administrator rights. Other file systems use the slower folder walk.
- Cancelling an uninstall batch stops it after the app that is running.
- Admin jobs refuse to run if any folder on the way to `%LOCALAPPDATA%\VibeTree\tmp` is a junction or symlink (a relocated profile, say). The error names the folder.
- Admin jobs need the UAC prompt to be approved by the same account that runs the app. If a standard user types another administrator's password, the broker runs as that account and the app can't reach it.
- Merging duplicates into hard links makes them one file: editing one copy changes all of them. Use it for files you don't edit, such as installers, media and archives. It only links files you own that no other account can change, and skips a copy whose permissions differ from the one kept, because linked names share one set of permissions.
- Not built yet: scheduled scans, reports and exports, and GPU use per app.

## Disclaimer

VibeTree changes files, programs and settings on your computer, but only the ones you confirm. Before you approve a confirmation, check every item in it: what it is, where it is, and what removing it costs. If you aren't sure about an item, leave it.

VibeTree is provided "as is", without warranty of any kind, express or implied, including fitness for a particular purpose. You use it at your own risk. You alone are responsible for what you remove or change with it and for any data that is lost as a result. The authors and contributors aren't liable for any claim, damages or other liability, including lost data, broken programs or an unbootable system, arising from its use. The Recycle Bin, the `.reg` backups and the other safeguards described above reduce the risk, but they don't remove it. Keep your own backups.

The first time it starts, the app asks you to confirm that you understand this, and every confirmation that removes or changes something repeats a short reminder.

## License

[MIT](LICENSE).
