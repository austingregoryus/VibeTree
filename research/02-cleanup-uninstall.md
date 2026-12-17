# VibeTree research 02: cleanup finder + bulk uninstaller

Date: 2026-10-24. Scope: Windows 11, Rust app. Covers bulk uninstall, "last used" detection, junk categories, prior art.

## 0. Provenance and confidence

Three kinds of evidence. Every claim below is tagged or cited.

- **[src]** Read directly from source code cloned this session (shallow clones, read-only).
  - BCU: `github.com/Klocman/Bulk-Crap-Uninstaller`, commit `30da609384c98ba6e35c6530129541ea4ff3970a` (HEAD 2026-09-08). Apache-2.0.
  - DriverStore Explorer: `github.com/lostindark/DriverStoreExplorer`. GPL-2.0/3.0 (LICENSE file is the GNU GPL; version not checked).
  - kondo: `github.com/tbillington/kondo`. npkill: `github.com/voidcosmos/npkill` (HEAD 2026-10-13, MIT).
  - BleachBit: `github.com/bleachbit/bleachbit`. Winapp2: `github.com/MoscaDotTo/Winapp2`.
- **[obs]** Observed on ONE developer machine (Win11 25H2, non-admin shell, NTFS C:, SysMain running). This is anecdote, not "typical". Sizes in particular are one user's data and are not reproduced here.
- **[web]** Web page, URL inline. Where search gave only a secondary source I say so.

Items marked **UNVERIFIED** are things I could not confirm from a primary source.

---

## A. Bulk uninstall mechanics

### A1. Where installed apps are enumerated

| Source | Location | Admin to read? | Notes |
|---|---|---|---|
| Registry Uninstall, 64-bit machine | `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*` | No | [obs] readable |
| Registry Uninstall, 32-bit on 64-bit | `HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*` | No | [obs] readable |
| Registry Uninstall, per user | `HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*` | No | [obs] Electron/Squirrel/per-user installers land here. Other users' hives need admin plus loading `NTUSER.DAT`. |
| MSI | `MsiEnumProducts` / `MsiGetProductInfo` (product-code GUIDs) | No | BCU re-enumerates before each MSI uninstall [src] |
| MSIX / Store | `Get-AppxPackage`, WinRT `PackageManager` | Current user: no. `-AllUsers`: admin | Doc: [Remove-AppxPackage](https://learn.microsoft.com/en-us/powershell/module/appx/remove-appxpackage) says `-AllUsers` needs admin. |
| winget | `winget list` | No | **Absent on one test machine** [obs]. Do not assume it exists. |
| Steam | Steam manifests via helper | No | BCU uses a helper EXE [src]. |
| Epic | `C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests\*.item` | No | [obs] directory and `.item` manifests exist when the launcher is installed. Not sourced from Epic docs. BCU has no Epic support (grep for Epic/GOG/Origin/Uplay found nothing [src]). |

Registry value names BCU reads [src `UninstallTools/Factory/RegistryFactory.cs`]: `BundleProviderKey`, `Comment`, `DisplayIcon`, `DisplayName`, `DisplayVersion`, `EstimatedSize`, `InstallDate`, `InstallLocation`, `InstallSource`, `ModifyPath`, `ParentKeyName`, `Publisher`, `QuietUninstallString`, `URLInfoAbout`/`URLUpdateInfo`/`HelpLink`, `SystemComponent`, `UninstallString`, `WindowsInstaller`.

Facts and gotchas:
- Microsoft documents only the MSI-written subset (DisplayName, DisplayVersion, Publisher, InstallDate, InstallLocation, InstallSource, EstimatedSize, ModifyPath, UninstallString, ...). Source: [Uninstall registry key properties](https://learn.microsoft.com/en-us/windows/win32/msi/uninstall-registry-key). `QuietUninstallString`, `SystemComponent`, `ParentKeyName` are NOT in that page. They are de-facto conventions. BCU reads them anyway.
- MSI `InstallDate` means "last time this product received service" (reset on patch or repair), per the same page. It is not always the first install date.
- `EstimatedSize` is in KB; BCU uses `Convert.ToInt64` because some apps write a string [src]. [obs] many named entries lack it.
- BCU handles `UninstallString_hidden`-style names via prefix match (`GetKeyFuzzy`) [src].
- [obs] Field coverage across named entries is patchy: many are `SystemComponent=1`, only a minority have `QuietUninstallString`, most have `UninstallString` but some have neither, and `InstallLocation`, `InstallDate` and `ParentKeyName` are often missing. Further keys have no `DisplayName` (updates, components).
- **Do NOT use `Win32_Product` (WMI) to list MSI apps.** It triggers a Windows Installer consistency check and may repair installs. [Microsoft KB 974524](https://support.microsoft.com/kb/974524). Read the registry or call `MsiEnumProducts`.
- Rust: `winreg` crate for registry; `windows` crate for `MsiEnumProductsW`, `MsiGetProductInfoW`. Store apps: `windows` crate WinRT `PackageManager` (not tested).

Store/MSIX property names verified [obs] via `Get-AppxPackage | fl *`: `Name, Publisher, PublisherId, Version, PackageFamilyName, PackageFullName, InstallLocation, IsFramework, IsResourcePackage, IsBundle, IsDevelopmentMode, NonRemovable, Dependencies, SignatureKind, Status`. Filter out `IsFramework`, `IsResourcePackage`, `NonRemovable`, and `SignatureKind=System` before showing. BCU marks `IsProtected` packages as SystemComponent and anything under `C:\Windows` as system [src `StoreAppFactory.cs`]. BCU's store uninstall is `Remove-AppxPackage -package <FullName> -confirm:$false` or its own `StoreAppHelper.exe /uninstall` [src].

Package removal API: `PackageManager.RemovePackageAsync` removes for the **current user only**; dependencies removed if nothing else depends on them. [MS Learn](https://learn.microsoft.com/uwp/api/windows.management.deployment.packagemanager.removepackageasync). `-AllUsers` is the admin path.

### A2. Silent uninstall by installer type, and how reliable detection is

| Installer | Silent uninstall | Source | Detection |
|---|---|---|---|
| MSI | `msiexec /x {ProductCode} /qn /norestart` (also `/qb`) | UI levels: [msiexec options](https://learn.microsoft.com/en-us/windows/win32/msi/command-line-options). BCU uses `MsiExec.exe /qb /X{guid} REBOOT=ReallySuppress /norestart` [src `UninstallManager.GetMsiString`]. | Reliable: `msiexec` in the string, or `WindowsInstaller=1`, or GUID key + MSI product enumeration. [obs] `WindowsInstaller=1` and msiexec in `UninstallString` appear on largely the same entries (overlap not tested). |
| Inno Setup | `unins000.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART` | [Inno uninstall params](https://jrsoftware.org/ishelp/topic_uninstcmdline.htm) (via search summary). Without `/NORESTART`, `/VERYSILENT` reboots without asking if needed. BCU uses exactly this triple [src]. | Filename regex `unins\d\d\d` AND sibling `.dat` exists [src `UninstallerTypeAdder`]. Fairly reliable. |
| NSIS | `Uninstall.exe /S` | NSIS `/S` works when SilentUnInstall is `normal` (the default); [NSIS ch.4](https://nsis.sourceforge.io/Docs/Chapter4.html). Case-sensitive. | Needs binary scan for the string `Nullsoft` [src]. Slow. |
| WiX Burn bundle | `bundle.exe /uninstall /quiet /norestart` (`-` or `/` prefix) | Secondary sources only (forum, vendor wiki). **UNVERIFIED** against wixtoolset.org. | Uninstall string contains `\Package Cache\{guid}\...exe` [src]. BCU treats as Msiexec. [obs] such entries exist. |
| InstallShield | Depends on project type: InstallScript MSI uses a recorded `.iss` (`setup.exe /s /f1"x.iss"`); ISMP uses `-silent`; MSI-based can use msiexec | [Revenera docs](https://docs.revenera.com/installshield/helplibrary/SilentUninstall.htm), Flexera forum threads. No universal switch. | Path contains `InstallShield Installation Information\{` [src]. [obs] such entries exist. |
| Squirrel (Electron) | `Update.exe --uninstall` | Semi-documented, not in `--help`: [Hexacorn list](https://www.hexacorn.com/blog/?p=5265). **UNVERIFIED** against Squirrel's own docs. Whether it is fully silent: **UNVERIFIED**. | `Update.exe --uninstall` in string. [obs] present for Electron/Squirrel apps. BCU has no Squirrel type: such entries are `Unknown` [src enum]. |
| electron-builder NSIS | Registry has `QuietUninstallString = "...\Uninstall X.exe" /allusers /S` | [obs] common for electron-builder apps | Use `QuietUninstallString` when present. |
| Store/MSIX | `Remove-AppxPackage` | A1 | By source (not registry). |
| PowerShell / other | arbitrary | | `powershell.exe` or `.ps1` in string [src]. |

**Detection reliability.** Registry alone cannot tell the installer type for most non-MSI apps. [obs] On one test machine most non-system entries are "some uninstall*.exe" with no recognisable pattern; the rest are mostly MSI, Inno-like, Burn, Squirrel and InstallShield. BCU's detection cascade [src `UninstallerTypeAdder.GetUninstallerType`]:
1. msiexec / `.msi` / `\Package Cache\{...}\*.exe` -> Msiexec
2. `sdbinst` + `.sdb` -> SdbInst
3. `InstallShield Installation Information\{` -> InstallShield
4. `powershell.exe` / `.ps1` -> PowerShell
5. file exists: `unins\d\d\d` name + sibling `.dat` -> Inno; else scan file text for `Nullsoft` -> NSIS
6. else Unknown. No uninstall string but an `InstallLocation` -> SimpleDelete (BCU synthesises `cmd.exe /C del /F /S /Q "<dir>\"`) [src `SimpleDeleteUninstallStringGenerator`].

Practical rule: **prefer a vendor `QuietUninstallString` when present**. Generate silent switches only for MSI and Inno (high confidence). For NSIS `/S` is likely fine but BCU deliberately does not trust it (see A3). For everything else, run the vendor uninstaller in its normal UI.

### A3. Bulk Crap Uninstaller internals (most important reference)

All paths relative to `source/UninstallTools/` unless noted. Commit `30da609`.

**Entry model.** `ApplicationUninstallerEntry` is built by a factory per source (`Factory/`: Registry, StoreApp, Steam, Oculus, Chocolatey, Scoop, WindowsFeature, WindowsUpdate, Script, Directory, Predefined). `DirectoryFactory` finds apps with NO registry entry by scanning Program Files folders ("orphaned" entries). `ConcurrentApplicationFactory`/`FactoryThreadedHelpers` run enumeration in parallel. Info adders (`Factory/InfoAdders/`) then fill gaps in priority order: install location, size (`FastSizeGenerator`), install date, 64-bit flag, executables (`AppExecutablesSearcher`), type, quiet strings. A related-entries scorer `ApplicationEntryTools.AreEntriesRelated` merges duplicate sources: scores install location equality (100), uninstall-string equality, publisher/version/date/name similarity (Sift4 string distance) with +/- points.

**Queued bulk uninstall.** `Uninstaller/BulkUninstallTask.cs`:
- One worker thread loops until no entry is `Waiting` or running. It polls every 500 ms.
- `ConcurrentUninstallerCount` clamps to 1..1000. Settings: `UninstallConcurrentMaxCount`, `UninstallConcurrentOneLoud`, `UninstallConcurrentDisableManualCollisionProtection` [src `Properties/Settings.settings`].
- **Yes, it can run several at once**, with collision rules. Default `ConcurrentUninstallerCount = 1` in the class [src].
- `OneLoudLimit = true`: only one non-silent (GUI) uninstaller at a time, so the user is not flooded.
- Type collisions (`CheckForTypeCollisions`): MSIEXEC, InstallShield, SdbInst, WindowsFeature, WindowsUpdate, Unknown, Chocolatey, PowerShell are all folded into one "Msiexec" class and **never run together**. Safe to run concurrently with each other and with that class: InnoSetup, Steam, NSIS, StoreApp, SimpleDelete (but not two of the same type at once: the check blocks identical types).
- Advanced collisions (`CheckForAdvancedCollisions`): block if a running entry has the same trimmed Publisher, or install locations nest (either is a prefix of the other), or for an MSI target if more than one `msiexec` process is running (`Process.GetProcessesByName("msiexec").Length > 1`; the idle service is always 1).
- Why: Windows Installer holds a global `_MSIExecute` mutex; a second MSI uninstall gets error 1618 `ERROR_INSTALL_ALREADY_RUNNING`. [MS: _MSIExecute mutex](https://learn.microsoft.com/windows/win32/msi/-msiexecute-mutex) (via search summary: only one session may enter server context).
- MSI entries cannot be "skipped" while running (only terminated), because that would stall every other MSI in the queue [src `BulkUninstallEntry.SkipWaiting`].

**Per-entry run** (`Uninstaller/BulkUninstallEntry.cs`):
- Before start: if registry key is gone -> mark Completed. If MSI, call `MsiEnumProducts` again; product absent -> Completed (skip).
- Snapshot all PIDs before launch. Watch the launched process AND all its child processes. For MSI also add children of every `msiexec` process. Remove dead PIDs. **Done = whole tree exited.** If the tree is empty and `InstallLocation` is set, also look for any process whose image lives under `InstallLocation` (`FindAndAddProcessesToWatch`) and keep waiting. Reason: many uninstallers spawn a copy and exit.
- Quiet uninstallers run at `BelowNormal` priority.
- Stall detection (`AutoKillStuckQuiet`): idle counter over watched process names; kill the tree after >30 idle ticks and report `UninstallError_UninstallerTimedOut`. A failed quiet run (`RetryFailedQuiet`) or a failed loud NSIS run is re-queued once (`_canRetry` true -> false). In code `RunUninstaller(..., safeMode: _canRetry)` is passed, so the FIRST run has `safeMode=true` (no NSIS `_?=` rewrite) and the RETRY has `safeMode=false`, which is when `UpdateNsisStartInfo` applies. This looks inverted vs the parameter doc comment; read from code, not run.
- Exit-code rules: MSI 1602 (user cancel) = skipped; NSIS 1 or 2 = cancelled; NSIS 1627 = OK; SimpleDelete exit 1 treated specially. Anything else non-zero = failed.
- `UpdateNsisStartInfo` (applied only on the retry run, see above): NSIS uninstallers copy themselves to `%TEMP%` and exit immediately, so the parent cannot wait or read an exit code. BCU copies the uninstaller to temp itself and runs it with `_?=<original dir>`, which stops the self-copy. Only done when there are no other arguments and the file name contains "uninst". Reason: NSIS exit codes ([NSIS appendix D](http://nsis.sourceforge.net/Docs/AppendixD.html#errorlevels), cited in the code comment).

**Silent handling.**
- `Inno`: `"<unins000.exe>" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART` [src `InnoSetupQuietUninstallStringGenerator`].
- `MSI`: `MsiExec.exe /qb /X{guid} REBOOT=ReallySuppress /norestart` (note `/qb`, not `/qn`) [src].
- **`NSIS`: BCU does NOT use `/S`.** `NsisQuietUninstallStringGenerator` builds `"UninstallerAutomatizer.exe" Nsis [/K] <UninstallString>`. `UninstallerAutomatizer` is a FlaUI (UI Automation) helper that finds the NSIS window and clicks "Next/Uninstall/Close" buttons by AutomationId and by localized button names from all languages [src `source/UninstallerAutomatizer/Automation/AutomatedUninstallManager.cs`]. It talks to the main app over a named pipe `UninstallAutomatizerDaemon` which receives PIDs to watch [src `BulkUninstallTask`]. Consequence: BCU's "silent" is partly "automated clicking", which works for hostile uninstallers with no switch, but is fragile and needs an interactive desktop session. First-run only: on retry, automation is skipped so the user can intervene.
- Steam: `SteamHelper.exe uninstall /silent <appId>`. Store: `StoreAppHelper.exe /uninstall`. Steam entries are `IsOrphaned = true`, size from `SizeOnDisk` [src].
- Microsoft Edge Beta special case: replaces `--uninstall` with `--force-uninstall` [src `PredefinedAppQuietUninstallStringGenerator`].
- `QuietUninstallerIsCLI`: for PowerShell/Steam/Store/etc. the console window is minimised.

**Junk / leftover scanning after uninstall** (`Junk/`):
- `JunkManager.FindJunk` reflects all `IJunkCreator` implementations, runs each against each target, then `CleanUpResults`: dedupe by display name per app (merging confidence records), drop paths equal to Windows known-folders (CSIDL + WinRT `KnownFolders`), drop anything under BCU's own folder.
- Scanners [src `Junk/Finders/`]:
  - Drive: `CommonDriveJunkScanner` walks `JunkSearchDirs` = Start Menu Programs (user + common), `%APPDATA%`, `%ProgramData%`, `%LOCALAPPDATA%`, `LocalLow`, VirtualStore subdirs, plus all Program Files roots; recurses to depth 2. Also `InstallLocationScanner`, `UninstallerLocationScanner`, `SpecificUninstallerKindScanner`, `PrefetchScanner` (matches `NAME.EXE-HASH.pf` against the app's executables), `WerScanner` (Windows Error Reporting), `ProgramFilesOrphans`.
  - Registry: `SoftwareRegKeyScanner` (`HKCU/HKLM\Software\<Company>\<Product>`), `UserAssistScanner` (ROT13 decode, match to InstallLocation), `AppCompatFlagScanner`, `ComScanner`, `FirewallRuleScanner`, `EventLogScanner`, `InstallerFoldersScanner`, `RegisteredApplicationsFinder`, `UninstallerKeySearcher`, tracing/debug/audio/heap scanners.
  - Misc: `ShortcutJunk`, `StartupJunk`. Startup: BCU attaches startup entries (Run/RunOnce incl. WOW, Startup folders, services, scheduled tasks, browser helpers) to each app during enumeration (`AttachStartupEntries`); `StartupJunk` lists those that still exist. Disabling uses Explorer's `StartupApproved` registry keys (`...\Explorer\StartupApproved\{StartupFolder,RunOnce32,...}`, HKCU or HKLM) via `NewStartupDisable.cs`, or an older method in `OldStartupDisable.cs` (not read in detail) [src `Startup/Normal/`].
- **Confidence** (`Junk/Confidence/`): additive integer score per result.
  - Level mapping `ConfidenceCollection.GetConfidence`: raw `<0` Bad; `<2` Questionable; `<5` Good; `>=5` VeryGood. Enum values Bad=5, Questionable=7, Good=9, VeryGood=12 (ordering only).
  - Records (`ConfidenceRecords.cs`): IsUninstallerRegistryKey +20; CompanyNameMatch +4; AllSubdirsMatched +4; ExplicitConnection +4; EmptyFolder +4; ProductNamePerfectMatch +2; NoSubdirs +2; DirectlyInsideKnownFolder -1; CompanyNameDidNotMatch -2; ProductNameDodgyMatch -2; ItemNameEqualsCompanyName -2; UsedBySimilarNamedApp -2; ManyFilesPresent -2; QuestionableDirectoryName -3; ExecutablesPresent -4; ProgramNameStillUsed -4; PublisherStillUsed -4; DirectoryStillUsed -7; IsStoreApp -10.
  - `GetWorstOffender()` returns the most negative reason, shown to the user.
  - v4.15 changelog: junk check for "belongs to a different, similarly-named app" to cut false positives (via search result: [Neowin 4.15](https://www.neowin.net/amp/bulk-crap-uninstaller-415/)).
- Safety rules worth copying: never treat a known/system folder as junk; require a positive signal (a record with Change>0) before even listing a drive item; check other installed apps' install locations before flagging a dir (`CheckIfDirIsStillUsed`).

**Elevation.** `source/app.manifest` sets `requestedExecutionLevel level="requireAdministrator"` (the active node; the others are in a comment). One UAC prompt at launch; all children inherit [src].

**Restore point.** BCU can create one via `SRSetRestorePointW` (`KlocTools/IO/SysRestore.cs`) [src]. It is a menu action / setting, not forced.

**"Last used"? BCU has none.** Grep of the whole `source/` tree for last-used/last-run/BAM/Amcache/SRUM finds only: UserAssist and Prefetch as *junk scanners*, `AdvancedFileInfo.LastAccessTime` (a generic file-properties wrapper), and `InstallDateAdder`, which sets install date to `Directory.GetLastWriteTime(InstallLocation)` when the registry has none [src]. BCU's "rating" column is a community/online rating, not usage.

**License.** BCU is Apache-2.0 (header on each file; `Licence.txt`). Code is reusable with attribution. Language is C#/.NET; VibeTree is Rust, so treat BCU as a spec not a library.

### A4. Revo, Geek, IObit

All closed source. Information is marketing-level or reviewer-level. **I could not verify implementation details.**
- Revo: runs the app's own uninstaller first, then scans for leftovers in Safe / Moderate / Advanced modes; deeper = more false positives. Forced Uninstall targets already-removed or broken apps. Pro has an install monitor that records changes during installation (so removal is exact). Sources: [Gridinsoft review](https://blog.gridinsoft.com/revo-uninstaller-safe-leftovers/), [Gizmodo download page](https://gizmodo.com/download/revo-uninstaller), [ghacks](https://www.ghacks.net/?p=2799). Revo's "last used" is unknown.
- Geek Uninstaller: shows name, size, install date (sortable); runs native uninstaller then scans leftovers; Force Removal; free edition has no batch. [ghacks](https://www.ghacks.net/?p=63719), [Technibble](https://technibble.com/geekuninstaller-efficient-uninstallation-of-stubborn-windows-programs).
- IObit: batch removal, deep scan after uninstall, real-time install monitor (Pro). Reviewer notes that it still needs user clicks per app. Same ghacks/comparison pages.
- Lesson: the install monitor is the only approach that gives certainty about leftovers, but requires being present at install time. VibeTree cannot assume that; heuristic scanning with confidence scoring (BCU style) is the realistic option.

### A5. Elevation and UAC

- Admin NOT needed: HKCU uninstallers, per-user Store removal, reading all Uninstall keys, `MsiEnumProducts`, `pnputil /enum-drivers` [obs: ran as non-admin].
- Admin needed: HKLM-installed apps' uninstallers (MSI per-machine, Program Files), `Remove-AppxPackage -AllUsers`, deleting under Program Files/Windows, DISM, vssadmin, `pnputil /delete-driver`.
- **One UAC prompt for many uninstalls:** two patterns.
  1. Whole app `requireAdministrator` (BCU). Simple. But per-user uninstallers then run elevated: they may resolve `%LOCALAPPDATA%`/HKCU for the elevating admin account, which is wrong if that account differs from the logged-in user (UAC over-the-shoulder). Needs care. Not verified on a standard-user setup.
  2. Standard-user UI + one elevated helper process launched once via `ShellExecute "runas"`, driven over a named pipe / IPC. Lets VibeTree run per-user work un-elevated and machine work elevated, and enumerate/size without any prompt. More code. (BCU's named-pipe daemon is for UI automation, not elevation.)
  A Microsoft engineer's personal-notes blog describes the "elevate once, then run the rest" bootstrapper pattern (not official guidance): [UAC in MSI notes](https://learn.microsoft.com/en-sg/archive/blogs/rflaming/uac-in-msi-notes-how-do-i-get-one-credential-dialog-for-a-multiple-package-install). Search summary only.
- Even with elevation, individual installers may show their own UAC prompt (EXE manifested `requireAdministrator` or flagged by installer-detection heuristics). Not controllable from outside.
- BCU's UI-automation helper (`UninstallerAutomatizer`) clicks real windows, so it presumably needs an interactive desktop session (inference from FlaUI use; not tested).

---

## B. "Last used" detection (highest risk)

### B0. Headline

**There is no reliable, admin-free, complete source of per-application last-used time on Windows.** BCU and (as far as visible) Revo/Geek do not provide it. Every available artifact is partial, user-disableable, or admin-only. Any "last used" column must be shown with a source label and confidence, and "unknown" must be a first-class value.

### B1. Per-source table

| Source | Records | Accuracy / gaps | Admin? | Parsing |
|---|---|---|---|---|
| **UserAssist** `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\UserAssist\{GUID}\Count` | Value name = ROT13 of path (or known-folder GUID prefix, or AUMID for Store apps); data = 72-byte struct: run count at offset 4, focus count/time, **FILETIME last run at offset 60** | Only programs launched via Explorer shell (Start, taskbar, double-click, shortcuts). Not CLI-launched, not services, not scheduled tasks. **Can be silently off or stale.** | No (HKCU) | Easy. [obs] parsed OK: 72-byte entries; GUIDs `{CEBFF5CD-...}` (exe) and `{F4E57C4B-...}` (shortcuts); that role assignment is forensic convention, consistent with my parsed output but not cited. Same GUIDs as BCU's scanner [src] and BleachBit [src `cleaners/windows_explorer.xml`]. |
| **BAM / DAM** `HKLM\SYSTEM\CurrentControlSet\Services\bam\State\UserSettings\<SID>` | Value name = full path, data = FILETIME of last execution | Execution evidence (not install). ~7 days retention reported by practitioners. DAM often empty on desktops. | **Yes** [obs]: access denied for `Get-ChildItem` and `reg query` | Paths are `\Device\HarddiskVolumeN\...`; need `QueryDosDevice` mapping. Sources: [winreg-kb](https://winreg-kb.readthedocs.io/en/latest/sources/system-keys/Background-activity-moderator.html), [IT-Connect](https://www.it-connect.fr/forensic-windows-analyser-le-bam-et-dam/). 7-day figure is practitioner-reported, not Microsoft-documented. Also no `State` segment on old builds. [obs] `...\bam\State\UserSettings` exists on 25H2. |
| **Prefetch** `C:\Windows\Prefetch\NAME.EXE-HASH.pf` | Per exe: run count, last 8 run times, files touched | Needs SysMain service. Win10+ files are MAM-compressed. Only exes launched after Prefetch started. | **Yes** [obs]: dir access denied | Compressed (Xpress Huffman); use libscca format notes (Joachim Metz). **UNVERIFIED here.** Forensic sources: [Belkasoft](https://belkasoft.com/windows-prefetch-forensics), [samsclass IR307](https://samsclass.info/152/proj/IR307.htm). Claim that Windows disables prefetch on SSDs is forum-level, not Microsoft-sourced. [obs] `EnablePrefetcher=3`, SysMain Running, on a machine whose boot disk is an SSD, so at least here it is on. A reported behaviour that `EnablePrefetcher=0` is ignored on newer builds, only stopping SysMain works (forum posts; unverified). 1024-file limit and 8 run times: not confirmed by search. |
| **Amcache.hve** `C:\Windows\appcompat\Programs\Amcache.hve` | Inventory of executables/drivers (path, hash, first-seen) | **Existence, not execution** ([Cyber Triage](https://www.cybertriage.com/blog/shimcache-and-amcache-forensic-analysis-2025/), [Velociraptor](https://docs.velociraptor.app/artifact_references/pages/windows.forensics.amcache)). Compatibility Appraiser scans folders on a schedule. | **Yes** [obs] | Registry hive file; locked live; needs VSS copy or `RegSaveKey` as admin. |
| **SRUM** `C:\Windows\System32\sru\SRUDB.dat` | Per-app CPU/network/energy by hour, app id table, ~30 days reported | Best "was it running" coverage over 30 days, including background. Not launch-based. | **Yes** [obs]: access denied | ESE database; locked live; ID-map table needed to resolve app names. [SANS ISC](https://isc.sans.edu/diary/SRUMDUMP+Version+3+Uncovering+Malware+Activity+in+Forensics/31896), [Velociraptor](https://docs.velociraptor.app/artifact_references/pages/windows.forensics.srum/). 30-day retention is secondary-source only. |
| **Jump lists / RecentDocs / Recent .lnk** | `%APPDATA%\Microsoft\Windows\Recent\AutomaticDestinations` (OLE compound files, name = AppID CRC64 of the path); `Recent\*.lnk` | Says a *document* was opened by an app, not that an app launched. Only document-centric apps. | No | OLE/CFB + LNK parsing; AppID-to-exe mapping via hash of path. **Not tested.** [obs] jump-list and `.lnk` files were being updated. |
| **File last-access time** on app exe | NTFS `LastAccessTime` | Polluted by scanners, indexers, AV, installers touching files. Updates deferred up to 1 hour. | No | Trivial. See B2. |
| **Install-folder exe LastAccess** | Same as above | Same pollution. Max over all exes is a weak upper bound. | No | Trivial |
| **Event log (Security 4688), Event 4689** | Process creation | Off by default (needs audit policy). | Yes | n/a |
| **Start-menu "Most used"** | Start_TrackProgs backs it | See below | No | n/a |

**UserAssist can be dead without telling you.** [obs] On one test machine UserAssist's newest entry was months old (both exe GUID and shortcut GUID), while jump lists and Recent were updated that day, and `HKCU\...\Explorer\Advanced\Start_TrackProgs = 0`. This is correlation: guides say that value is the "Let Windows improve Start and search results by tracking app launches" privacy toggle, 1 by default ([ElevenForum](https://www.elevenforum.com/t/enable-or-disable-app-launch-tracking-in-windows-11.3727/post-72926)), but none of the sources I found state that it also stops UserAssist updates. **Causation UNVERIFIED.** Treat "UserAssist silent for months while other activity is current" as a sign the source is off, and do not infer "app not used".

### B2. Last-access time on Windows 11

- `fsutil behavior query disablelastaccess` on the test machine (25H2): `DisableLastAccess = 2 (System Managed, Last Access Time Updates ENABLED)` [obs].
- Microsoft's [fsutil behavior page](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/fsutil-behavior) documents only 0/1 and says NTFS can defer on-disk updates by up to one hour while in-memory queries are accurate. It does **not** document the "System Managed" value or any default. Widely repeated claim that "system managed" disables updates on large volumes: **UNVERIFIED** (and on this 2 TB volume updates are enabled, which contradicts a naive size threshold).
- Treat it as a per-machine setting: query `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\NtfsDisableLastAccessUpdate` and probe actual behavior. Microsoft documents only values 0/1. The observed `fsutil` output for value 2 says "System Managed, ... ENABLED"; the conventional bit reading (bit 0 = disabled, bit 1 = system-managed) is INFERRED from that string, not sourced. I did not read the raw registry value.
- Pollution evidence [obs]: two unrelated executables in different folders had an identical access time, i.e. a bulk touch (scan/updater), not user launches. Do not use alone.

### B3. What BCU and Revo use

- BCU: nothing (see A3). Install date from registry, else directory last-write time.
- Revo / Geek / IObit: show install date and size. Whether any computes "last used": **UNKNOWN** (closed source, no source found).
- Windows Settings "Installed apps": shows size and install date (no last-used). Not re-verified this pass.

### B4. Recommended combined heuristic

Compute `last_used = max(evidence)` and attach `{source, timestamp, confidence}` per evidence, never a single bare timestamp.

1. **Always (no admin):** UserAssist (match exe path to app's install location or AUMID for Store apps) -> `High` if recent entry exists for the app AND UserAssist is "alive" (its global newest entry is within ~14 days, and `Start_TrackProgs != 0`).
2. **Always:** Jump lists / Recent .lnk targets pointing into the app dir -> `Medium` (document opened).
3. **Always, as weak fallback:** newest `LastAccessTime` over the app's main exe files (skip files whose time equals the time of many other files in the same minute: bulk-touch filter) -> `Low`. Only if `NtfsDisableLastAccessUpdate` says updates are on.
4. **If elevated (optional "deep scan" button):** BAM (7-day window, high accuracy), Prefetch (.pf run times, high), SRUM (30-day background use, medium), Amcache (existence only, for "last seen", low).
5. **Output:** `Used within N days: yes/no/unknown`. "Unknown" is the default. Offer "likely unused" ONLY when (a) at least one *alive* source covers the app's launch style and (b) no evidence exists; never when all sources are stale/disabled. Show "not tracked on this PC" when UserAssist is dead and no admin sources were used.
6. Always show age since install (registry `InstallDate` or folder time) beside last-used, so "installed 400 days ago, no evidence of use" is visible, as well as how recent the evidence is.

Parsing effort ranking (cheapest first): UserAssist, file times, Recent .lnk, BAM (+ device path mapping), Prefetch (decompress), Amcache hive, jump lists (CFB), SRUM (ESE). Rust crates exist for some (e.g. `nt-hive`, `frnsc-prefetch`); I have NOT verified crate quality or maintenance.

---

## C. Junk / reclaimable space categories on Windows 11

Per-category sizes are one machine's data and are deliberately omitted. Treat any "typical" size as anecdotal unless cited.

### C1. Windows system categories

| Category | Path | Size | Clean how | Admin | Risk |
|---|---|---|---|---|---|
| Windows.old | `C:\Windows.old` | Varies | Disk Cleanup "Previous Windows installation(s)" handler (`Previous Installations`), or Storage Sense/Settings. Never raw delete (ACLs/TrustedInstaller). | Yes | Medium: loses rollback |
| $Windows.~BT / ~WS | `C:\$Windows.~BT`, `C:\$WINDOWS.~WS` | Varies | Handlers `Upgrade Discarded Files`, `Windows Upgrade Log Files`, `Windows ESD installation files`, `Temporary Setup Files` | Yes | Low-Medium |
| SoftwareDistribution\Download | `C:\Windows\SoftwareDistribution\Download` | Varies (readable non-admin) | Stop `wuauserv`/`bits`, clear, restart; or handler `Update Cleanup`. | Yes to delete | Low (re-download) |
| WinSxS / component store | `C:\Windows\WinSxS` | Needs admin to measure | `DISM /Online /Cleanup-Image /AnalyzeComponentStore` (report), `/StartComponentCleanup` (removes superseded now, no 30-day grace), `/ResetBase` (removes all superseded; **installed updates can no longer be uninstalled**). [MS: Clean up WinSxS](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/clean-up-the-winsxs-folder). [obs] `/AnalyzeComponentStore` fails non-admin with **Error 740**. | Yes | `StartComponentCleanup`: low. `ResetBase`: medium (one-way). **Never delete WinSxS files by hand.** |
| WinSxS size reporting | | | Explorer overstates because of hard links; use the DISM "Actual Size" field. [MS: Determine actual size of WinSxS](https://learn.microsoft.com/pl-pl/windows-hardware/manufacture/desktop/determine-the-actual-size-of-the-winsxs-folder?view=windows-10) (via search). Don't count WinSxS as reclaimable from an Explorer size. |
| Delivery Optimization cache | `C:\Windows\ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache` | Unreadable non-admin [obs] | `Delete-DeliveryOptimizationCache` cmdlet exists [obs]; handler `Delivery Optimization Files` | Yes | Low |
| Windows Error Reporting | `C:\ProgramData\Microsoft\Windows\WER`, `%LOCALAPPDATA%\Microsoft\Windows\WER`, `%LOCALAPPDATA%\CrashDumps` | Usually small | Handler `Windows Error Reporting Files`; delete files | Machine: Yes. User: No | Low |
| Memory dumps | `C:\Windows\MEMORY.DMP`, `C:\Windows\Minidump` | Varies | Handlers `System error memory dump files`, `...minidump files` | Yes | Low (lose crash evidence) |
| Temp | `%TEMP%` = `%LOCALAPPDATA%\Temp`, `C:\Windows\Temp` | Can reach many GB | Delete files not in use; skip anything modified in last ~24 h; many files locked. Handler `Temporary Files` | User: No. Windows\Temp: Yes | Low. Typically the largest safe win. |
| Thumbnail cache | `%LOCALAPPDATA%\Microsoft\Windows\Explorer\thumbcache_*.db` (+iconcache) | Varies | Handler `Thumbnail Cache`; files locked by Explorer, need restart of explorer.exe or handler | No | Low |
| D3D shader cache | `%LOCALAPPDATA%\D3DSCache`, `%LOCALAPPDATA%\NVIDIA\DXCache`, `...\NVIDIA\GLCache`, `AMD\DxCache` | Varies | Handler `D3D Shader Cache`; or delete (rebuilt on demand, brief stutter) | No | Low |
| **Windows Installer cache** | `C:\Windows\Installer` (`*.msi`, `*.msp`), `...\Installer\$PatchCache$` | **Can reach tens of GB** (readable non-admin) | **Do not delete by hand.** The files are the cached local packages that repair, patch uninstall and app uninstall depend on. Deleting a patch still registered to a product makes later maintenance fail ([MS Setup blog: safely delete orphaned patches](https://devblogs.microsoft.com/setup/how-to-safely-delete-orphaned-patches/)). Safe method: enumerate registered products/patches via the Windows Installer API (`MsiEnumProducts`/`MsiEnumPatches`, `MsiGetProductInfo`... `LocalPackage`) and treat only unreferenced files as orphans. I did not see that algorithm stated in the Heath Stewart post (it points to `msizap` or a script) so the exact API sequence is **UNVERIFIED**. Third-party PatchCleaner recommends *move, not delete*, and warns of false positives ([HomeDev](https://homedev.com.au/free/patchcleaner)). `$PatchCache$` is Windows-managed; no source says it is safe to remove. | Delete: Yes | **HIGH.** Ship as "report only" or "move to quarantine" with restore. Default OFF. |
| hiberfil.sys / pagefile / swapfile | `C:\hiberfil.sys` (when hibernate is on), `pagefile.sys`, `swapfile.sys` | Varies | Info only. Hibernate off: `powercfg /h off` (admin); pagefile via System settings. | Yes | Medium. Info only. |
| System Restore shadow copies | VSS storage on each volume | Admin to query | `vssadmin list shadowstorage`; `vssadmin delete shadows /for=C: /oldest /quiet`; resize with `vssadmin resize shadowstorage /for=C: /on=C: /maxsize=...` (note: resizing deletes old restore points). Sources: [MakeTechEasier](https://maketecheasier.com/free-up-drive-space-by-removing-shadow-copies), [ElevenForum](https://www.elevenforum.com/t/delete-restore-points-for-system-restore-and-point-in-time-restore-in-windows-11.47771/) (secondary). | Yes | Medium-High: removes rollback points |
| Recycle Bin | `$Recycle.Bin` per drive per SID | Varies | `SHEmptyRecycleBinW` / handler; Storage Sense can auto-delete after N days ([MS: Storage Sense](https://support.microsoft.com/kb/5000679)) | No (own items) | Low, but irreversible. Confirm. |
| CBS logs | `C:\Windows\Logs\CBS` | Varies | Delete old `.log`/`.cab`; handler `Setup Log Files` | Yes | Low |
| Feature caches via handlers | `Windows Defender`, `Feedback Hub Archive log files`, `Diagnostic Data Viewer database files`, `Language Pack`, `RetailDemo Offline Content`, `Offline Pages Files`... | | Disk Cleanup handlers | Mixed | Low |

### C2. Drivers (DriverStore)

- Enumerate: `pnputil /enum-drivers` works **non-admin** [obs]. Output: Published Name (`oemNN.inf`), Original Name, Provider, Class, Version/date, Signer, Attributes. [MS PnPUtil syntax](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/pnputil-command-syntax) (`/enum-drivers`, `/delete-driver <oem#.inf> [/uninstall] [/force] [/reboot]`, Win10 1607+). `/force` deletes even if in use. Deletion needs admin.
- [obs] On one test machine several original INF names appear more than once. A duplicate count is a **crude upper bound**: e.g. `usb_device.inf` can appear many times as distinct libwdi packages for different devices, not old versions.
- How DriverStore Explorer decides "old" [src `Rapr/DSEForm.cs` `CtxMenuSelectOldDrivers_Click`]:
  - Group by `(DriverClass, DriverExtensionId, DriverPkgProvider, DriverInfName)`.
  - Within a group, sub-group by `(DriverVersion, DriverDate)`, sort newest first; keep the newest sub-group.
  - Candidates = older sub-groups where **every package has no device association** (`HasDeviceAssociation == false`). Device association needs SetupAPI/device enumeration, not `pnputil /enum-drivers` output.
  - Excludes `ntprint.inf` and unknown INF names. Optional setting to exclude boot-critical drivers (`IncludeBootCriticalInOldDriverSelection`).
  - Flags entries whose date is newer than the newest version's date (anomaly).
  - Deletion via SetupAPI (`DeleteDriver(..., forceDelete)`), PnPUtil, or DISM backends (`NativeDriverStore.cs`, `PNPUtil.cs`, `DismUtil.cs`).
- DSE is GPL: port the *idea*, not code.
- Vendor leftovers: `C:\NVIDIA`, `C:\AMD`: may be absent [obs]; these are installer extraction folders, safe to delete when the installer is not running (known practice, not sourced). NVIDIA DXCache covered above.

### C3. Disk Cleanup (cleanmgr) and Storage Sense

- `cleanmgr.exe` handlers are registry keys under `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches\<name>`. [obs] Handlers present include Temporary Files, Thumbnail Cache, D3D Shader Cache, Delivery Optimization Files, Recycle Bin, Update Cleanup and Windows Error Reporting Files; the exact set varies by Windows build.
- Script-driven use: `cleanmgr /sageset:N` stores choices as `StateFlagsNNNN` DWORDs on each handler key (value 2 = include); `/sagerun:N` runs them. [MS KB 253597](https://support.microsoft.com/kb/253597). No Microsoft deprecation notice found, and `cleanmgr.exe` exists on the test machine [obs]. Win11 support beyond that is not explicitly documented.
- COM route: a handler is an `IEmptyVolumeCache`/`IEmptyVolumeCache2` COM server: `InitializeEx`, `GetSpaceUsed`, `Purge`, `Deactivate`. [MS docs](https://learn.microsoft.com/en-us/windows/win32/lwef/disk-cleanup), [GetSpaceUsed/Purge](https://learn.microsoft.com/en-us/windows/win32/api/emptyvc/nn-emptyvc-iemptyvolumecache2). A third party enumerating `VolumeCaches`, `CoCreateInstance`-ing each CLSID and calling these methods is **feasible per the interface contract but I found no open-source client implementation and did not test it**. Recommend: use handlers for *sizing and cleaning Windows-owned categories* (they encode Microsoft's own safety rules), and shell out to `cleanmgr /sagerun` as the fallback; do not reimplement Windows.old removal.
- Storage Sense: system drive only; cleans temp files, Recycle Bin after a set age; Downloads untouched unless configured. [MS support](https://support.microsoft.com/kb/5000679). Per-user, configurable, and already covers Temp + Recycle Bin. VibeTree adds value on dev caches, app caches, driver store, installer cache, per-folder drill-down.

### C4. Developer and application caches

Verified paths use "[obs]" = resolved by the tool's own command on one test machine, or "[web]" = official docs.

| Item | Path / command | Size | Safe clean | Notes |
|---|---|---|---|---|
| npm | `npm config get cache` = `%LOCALAPPDATA%\npm-cache` ([npm docs](https://docs.npmjs.com/cli/v11/commands/npm-cache)) | Grows over time | `npm cache clean --force` or delete | Self-healing cache. Low risk. |
| pnpm store | `pnpm store path` -> `%LOCALAPPDATA%\pnpm\store\v11` ([pnpm docs](https://pnpm.io/settings/store)) | Can reach tens of GB | `pnpm store prune` (removes unreferenced). Deleting the whole store breaks hard links -> projects keep working but lose dedupe | Sizes via hard links can double-count across drives. |
| yarn v1/berry | `%LOCALAPPDATA%\Yarn\Cache` (v1); berry per-project `.yarn/cache` or global `%LOCALAPPDATA%\Yarn\Berry\cache` | Varies | `yarn cache clean` | Paths **UNVERIFIED** this pass. |
| bun | `~/.bun/install/cache` | Varies | `bun pm cache rm` | Path **UNVERIFIED** (found folder `~/.bun` only). |
| pip | `pip cache dir` = `%LocalAppData%\pip\cache` | Varies | `pip cache purge` | |
| uv | `uv cache dir` = `%LOCALAPPDATA%\uv\cache` ([uv docs mirror](https://www.mintlify.com/astral-sh/uv/concepts/cache)) | Can reach tens of GB | `uv cache prune` (unused only; "safe to run periodically"), `uv cache clean` (all) | Prefer prune. |
| conda pkgs | `<conda>\pkgs` | Varies | `conda clean --all` | UNVERIFIED |
| poetry | `%LOCALAPPDATA%\pypoetry\Cache` | Varies | `poetry cache clear --all .` | |
| pipx | `~\pipx` | Varies | | Venvs of installed tools: not cache. Do not delete. |
| cargo | `%USERPROFILE%\.cargo\registry\{cache,src,index}`, `git\{db,checkouts}` ([Rust blog](https://blog.rust-lang.org/2023/12/11/cargo-cache-cleaning/)) | Varies | Delete `registry/src` and `registry/cache` (re-downloaded). Cargo's auto-GC is unstable/nightly | Low |
| cargo `target/` | per project, next to `Cargo.toml` | see node_modules note | `cargo clean` or delete | Rebuild cost. Detect staleness like kondo. |
| rustup | `~\.rustup\toolchains` | Varies | `rustup toolchain uninstall <name>` | Not a cache: user choice. List only. |
| Go | `go env GOMODCACHE` = `~\go\pkg\mod`, `GOCACHE` = `%LOCALAPPDATA%\go-build` | Varies | `go clean -modcache`, `go clean -cache` | Low |
| Gradle | `~\.gradle\caches` | Can reach several GB | Delete caches; Gradle daemons must be stopped | Low-Medium (re-download) |
| Maven | `~\.m2\repository` | Varies | Delete (re-download) | Offline builds break |
| NuGet | `dotnet nuget locals all --list`: global-packages `~\.nuget\packages`, http-cache `%LOCALAPPDATA%\NuGet\v3-cache`, temp, plugins-cache | Varies | `dotnet nuget locals all --clear` | Low |
| Docker Desktop + WSL2 | [obs] `%LOCALAPPDATA%\Docker\wsl\disk\docker_data.vhdx`, `...\wsl\main\ext4.vhdx`. Docker guide cited ext4.vhdx under a different folder: layout changes by version. | Can reach tens of GB | `docker system prune`/`docker builder prune` then `wsl --shutdown` and compact (below) | Pruning removes images/containers: confirm. |
| WSL distro disks | [obs] Ubuntu `ext4.vhdx` under `%LOCALAPPDATA%\Packages\CanonicalGroupLimited.Ubuntu_*\LocalState` | Often tens of GB | Compact (below). Delete = destroy distro. | |
| VHDX compaction | `wsl --shutdown`; elevated `Optimize-VHD -Path <vhdx> -Mode Full` (needs Hyper-V module; [obs] cmdlet exists on the test machine); else `diskpart` `select vdisk file=...` / `attach vdisk readonly` / `compact vdisk` / `detach vdisk`. If the disk was set sparse (`wsl --manage <distro> --set-sparse true`), `Optimize-VHD` fails with "must not be sparse" -> `--set-sparse false` first. `wsl --manage --resize` **grows**, it does not shrink. Sources: [MS Q&A on sparse](https://learn.microsoft.com/en-us/answers/a/1444303), [WSL disk space](https://learn.microsoft.com/lb-lu/windows/wsl/disk-space) (via search). | | Admin. | **Medium** (shutting WSL/Docker, data-adjacent). Backup advised by tool authors. |
| Android SDK/AVD | `%LOCALAPPDATA%\Android\Sdk`, `~\.android\avd` | Large (SDK, not junk) | Remove via sdkmanager; AVD images per device | Not a cache. List only. |
| VS Code | `~\.vscode\extensions`, `%APPDATA%\Code\{Cache,CachedData,CachedExtensionVSIXs,GPUCache,logs}`; also `.vscode-insiders` | Varies | Caches: delete. Extensions: user choice. | Old extension versions can remain after updates: not verified. |
| Cursor | `%APPDATA%\Cursor` | Varies | Cache subdirs only | |
| JetBrains | `%LOCALAPPDATA%\JetBrains\<Product><ver>` (caches), `%APPDATA%\JetBrains` (settings) | Varies | Per-version dirs for uninstalled IDE versions are the target | UNVERIFIED path details |
| Visual Studio | `%LOCALAPPDATA%\Microsoft\VisualStudio` | Varies | ComponentModelCache etc. | |
| Chrome/Edge | `%LOCALAPPDATA%\Google\Chrome\User Data\<Profile>\{Cache,Code Cache,GPUCache}`; Edge under `Microsoft\Edge\User Data` | Can be large (whole `User Data`, includes profile data!) | Delete `Cache`, `Code Cache`, `GPUCache` only while browser closed. **Never delete the whole `User Data`.** | Subfolder names from known Chromium layout, not re-verified this pass. |
| Firefox | `%LOCALAPPDATA%\Mozilla\Firefox\Profiles\*\cache2` (expected; BleachBit's `cleaners/firefox.xml` [src] names cache2 and profiles at `%AppData%\Mozilla\Firefox\Profiles\*`) | Varies | Delete `cache2` while closed; never touch the profile root | Exact Windows cache path **UNVERIFIED** (my grep showed only Linux cache paths) |
| Electron apps | `%APPDATA%\<app>\{Cache,Code Cache,GPUCache}` | Varies (whole dirs) | Same subfolders | Same note |
| Unity/Unreal | `%LOCALAPPDATA%\Unity` (Asset Store, cache), `%LOCALAPPDATA%\UnrealEngine`, project `DerivedDataCache`, `Intermediate`, `Library`, `Binaries` | Varies | project-level via artifact scanner (kondo/npkill lists these) | |
| HuggingFace | `~\.cache\huggingface` (`HF_HOME` overrides) | Can reach tens of GB | `huggingface-cli delete-cache` | |
| Ollama / LM Studio | Ollama default models dir is user-profile `.ollama\models` (or `OLLAMA_MODELS`); LM Studio `~\.lmstudio\models` or `~\.cache\lm-studio` | Large | Model files: user choice, show as "large models" not junk | Paths from knowledge, **UNVERIFIED** here. |
| `node_modules` | per project | Can reach tens to hundreds of GB on a developer machine (hard links/duplication across many worktrees may inflate) | Delete; reinstall | Anecdotal. |
| `.venv`/`venv`, `__pycache__`, `.next`, `dist`, `build`, `target` | per project | | see C5 | |

### C5. How npkill and kondo find project artifacts and decide staleness

**kondo** [src `kondo-lib/src/lib.rs`, `kondo/src/main.rs`, MIT]:
- Project type detection by **marker file** in a directory: `Cargo.toml`, `package.json`, `*.csproj`/`*.fsproj`/`Assembly-CSharp.csproj`, `stack.yaml`, `cabal.project`, `build.sbt`, `pom.xml`, `build.gradle(.kts)`, `CMakeLists.txt`, `*.uproject`, `*.ipynb`/`*.py` (Python), `pixi.toml`, `composer.json`, `pubspec.yaml`, `mix.exs`, `Package.swift`, `build.zig`, `project.godot`, `.terraform.lock.hcl`, `turbo.json`, `Podfile`, and more.
- Each type maps to fixed artifact dir names. Examples: Cargo `target`, `.xwin-cache`; Node `node_modules`, `.angular`; React Native adds `android/build`, `ios/Pods`, `.expo`, `.metro`; Unity `Library, Temp, Obj, Logs, Builds`; Gradle `build`, `.gradle`; Maven `target`; Stack `.stack-work`; Cabal `dist-newstyle`.
- Context disambiguation: Node + React Native check (`is_react_native_project`).
- **Staleness** = most recent modification time of any file in the project, via `ignore::WalkBuilder` (which by default honours `.gitignore`, so the artifact dirs themselves are mostly excluded from the age calculation), seeded with the project root dir mtime. CLI `--older N<unit>` keeps only projects whose newest file is older than N. It also supports ignore dirs, same-filesystem and follow-symlinks options. (Reasoning that gitignore exclusion keeps `target` rebuilds from resetting age is inferred from `ignore`'s documented defaults; I did not run it.)

**npkill** [src `src/core/**`, MIT]:
- **Name-based**, not marker-based: search for directories whose name is in a target list. Default profile `node`; profiles include `node` (node_modules, .npm, .pnpm-store, .next, .nuxt, .angular, .svelte-kit, .vite, .nx, .turbo, .parcel-cache, .cache, coverage, .swc, ...), `python` (`__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.tox`, `.nox`, `.venv`, `venv`, `htmlcov`), `java` (`target`, `.gradle`, `out`), `android`, `swift`, `dotnet` (`obj`, `TestResults`, `.vs`), `rust` (`target`), `elixir` (`_build`, `deps`, `cover`), `haskell`, `scala`, `cmake`, `unity`, `unreal` (`Intermediate`, `DerivedDataCache`, `Binaries`), `godot` (`.import`, `.godot`), `all`.
- Global ignore set (never descended into except when matching a target): `.git`, `.svn`, `.hg`, `.Trash`, `System Volume Information`, `.nvm`, `.rustup`, `.pyenv`, `.deno`, `.vscode`, `.idea`, IDE dirs, and heavy dirs `node_modules`, `target`, `build`, `dist`, `.cache`, `.venv`, `venv`, `__pycache__`.
- **Sensitive flag** (`isDangerous`/`isSensitive`): marks results inside `~/.config`, `~/.local/share`, `~/.cache`, any top-level hidden folder in HOME except `.npm`/`.pnpm`, macOS `.app` bundles, hidden paths on UNC shares.
- **Age** = newest file mtime (`mtimeMs`) found by recursively `stat`-ing files and skipping dirs named `node_modules`, `.git`, `coverage`, `dist` (case-insensitive). Which directory it scans (artifact dir vs its parent project) at the call site I did not trace: **UNVERIFIED**. README says "age: last time the most recent file was modified in the workspace".
- CLI: sort by size/path/age, `--exclude`, `--dry-run`, `-D` delete-all style options.

**VibeTree takeaway:** combine both. Marker-file project detection (kondo) avoids deleting a `build` or `target` dir that is just a folder name; staleness from newest non-artifact, non-gitignored source file (kondo) with a floor of ~30 days (default) and never when `.git` shows recent commit/checkout activity (git `HEAD`/`index` mtime, **my suggestion, not in either tool**); sensitive-path guard from npkill.

---

## D. Prior art for "junk finder" UX and reusable definitions

- **BleachBit** [src repo]: GPL-3.0-or-later (SPDX header in each XML; `COPYING` is GPL). 110 files in `cleaners/` incl. windows_explorer, google_chrome, microsoft_edge, firefox, discord, slack, docker, python, java, android_studio, claude, ... CleanerML format: `<cleaner id os><label><option id><label><description><warning><action command="delete|winreg|..." search="glob|walk.files|..." path="%APPDATA%\...">` (seen in `windows_explorer.xml`). Format is simple and documented; **definitions are GPL**, so bundling the XML in a non-GPL binary is a legal question I am flagging, not resolving. Safer: write your own definitions, or load BleachBit files at runtime from user-supplied location.
- **Winapp2.ini** [src `Winapp2.ini` header, `License.md`]: **CC BY-SA 4.0**; 4,068 entries in the build I cloned (v260915). Header text: copy/modify/share, but redistribute under the same license and attribute the winapp2 project. Used by CCleaner and other cleaners (BleachBit, FluentCleaner, SystemNinja appear under `Non-CCleaner/`). INI format with `FileKeyN`, `RegKeyN`, `Detect`, `LangSecRef`. Reuse as a *data file* with attribution is the cleanest route; ShareAlike applies to the data, not necessarily to your executable (legal reading **not verified**: get advice).
- **CCleaner**: closed; uses winapp2. **CleanMyPC**: closed; no details collected. **Windows Storage Sense / Settings > System > Storage > Temporary files**: surfaces the same cleanmgr handlers (my inference; not confirmed).
- UX patterns worth copying (BCU/BleachBit/npkill): per-item risk/confidence label with the "worst offender" reason; dry-run size preview before any delete; "report only" for dangerous categories; undo via restore point or quarantine folder; a "sensitive path" warning; show last-modified age next to size.

---

## E. Implications for VibeTree

### E1. Junk categories ranked by (typical reclaimable size x safety)

Ranking uses rough, anecdotal size ranges plus general reasoning; re-weigh once real telemetry exists. Safety 1 (safest) to 5.

| Rank | Category | Typical size (anecdotal) | Safety | Admin |
|---|---|---|---|---|
| 1 | User `%TEMP%` (older than 24h) | 1-12 GB | 1 | No |
| 2 | Package manager caches: npm, pnpm (prune), pip, uv (prune), NuGet, Go, Gradle, Maven, cargo registry | 5-50 GB | 1-2 | No |
| 3 | Browser and Electron `Cache/Code Cache/GPUCache` subfolders only | 1-10 GB | 1-2 | No |
| 4 | Stale project artifacts (`node_modules`, `target`, `.venv`, `.next`, `dist`) with age >N days and marker file | 5-200 GB | 2 (rebuild cost) | No |
| 5 | Shader caches, thumbnail cache, WER/crash dumps (user) | 0.5-2 GB | 1 | No |
| 6 | Recycle Bin | variable | 2 (irreversible, ask) | No |
| 7 | SoftwareDistribution\Download, Delivery Optimization, CBS logs, Windows\Temp | 0.3-5 GB | 2 | Yes |
| 8 | `DISM /StartComponentCleanup` | 1-10 GB (UNVERIFIED size) | 2 | Yes |
| 9 | Windows.old / $WINDOWS.~BT via cleanmgr handlers | 10-30 GB when present | 3 (loses rollback) | Yes |
| 10 | WSL/Docker VHDX compaction | up to tens of GB | 3 | Yes |
| 11 | DriverStore old versions (no device association) | 0.5-4 GB | 3 | Yes |
| 12 | System Restore shadow storage | variable | 4 | Yes |
| 13 | `C:\Windows\Installer` orphaned files | up to tens of GB | **5: report-only/quarantine** | Yes to delete |
| - | `DISM /ResetBase`, hiberfil, pagefile | | 4-5, **info only / one-way** | Yes |

### E2. Uninstall engine design (borrow from BCU, but in Rust)

1. **Enumerate** (parallel, no admin): HKLM 64 + WOW + HKCU Uninstall, `MsiEnumProducts`, `Get-AppxPackage`-equivalent (current user), optional winget if present, Steam manifests, Epic `.item` manifests. Merge duplicates with an `AreEntriesRelated`-style score. Hide `SystemComponent=1`, entries with `ParentKeyName`, Store frameworks/resource/NonRemovable by default.
2. **Classify** installer type with BCU's cascade (MSI, Burn, Inno, NSIS-by-binary-scan, InstallShield, Squirrel [add; BCU lacks it], Store, SimpleDelete). Cache NSIS scan results; scan only the first N MB.
3. **Choose command** in order: vendor `QuietUninstallString` -> MSI (`/qn` or `/qb`, `REBOOT=ReallySuppress /norestart`) -> Inno (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`) -> NSIS `/S` marked "may need UI" (BCU does not trust it and uses UI automation; copying that is optional and heavy) -> else normal UI. Record per-app "silent confidence".
4. **Scheduler**: single async queue. Serialize MSI-class + Unknown + InstallShield + PowerShell (one lane). Allow concurrency for Inno/NSIS/Store/SimpleDelete, capped (default 2-3), blocking same-publisher and nested-install-location pairs, one GUI uninstaller at a time. Pre-check `MsiEnumProducts` before each MSI run; treat 1618 as retry-with-backoff.
5. **Completion**: PID snapshot before launch, follow the process tree (use job objects in Rust for the tree), add all `msiexec` children for MSI, fall back to "any process from InstallLocation". Handle NSIS copy-to-temp by running with `_?=<dir>` after copying. Hard timeout and stall detection; per-type cancel/OK exit codes (MSI 1602/1618/3010 reboot, NSIS 1/2/1627). Re-check the registry key and install dir after exit to confirm removal.
6. **Leftover scan** after each uninstall (not concurrent with uninstalls): BCU-style scanners (install dir, `%APPDATA%`/`%LOCALAPPDATA%`/`%ProgramData%`/Start Menu by name, `HKCU/HKLM\Software\<Publisher>\<Product>`, uninstall key, startup entries, scheduled tasks, services, firewall rules, Prefetch, WER). Additive confidence score with explicit reasons; default-select only VeryGood/Good; never touch known folders; "still used by another app" penalty. Delete via recycle-bin-or-quarantine; registry export to `.reg` before delete.
7. **Safety**: optional restore point (`SRSetRestorePointW`, needs admin), dry run, per-item undo, dedicated log.
8. **Elevation**: unprivileged UI + on-demand elevated helper (one UAC for the session) rather than a `requireAdministrator` main process; run HKCU and per-user Store removal in the user context.

### E3. Last-used heuristic

See B4: UserAssist (if alive) + jump lists/Recent + filtered LastAccess in the default path; BAM/Prefetch/SRUM as an optional elevated "deep scan"; always "Unknown" by default; surface source and confidence; display install age and evidence age separately. Do not auto-select "unused" apps for removal on the strength of a single weak source.

### E4. Operations that require admin

Confirmed or documented: `DISM /AnalyzeComponentStore` and `/StartComponentCleanup` ([obs] Error 740); `pnputil /delete-driver`; Delivery Optimization cache read/clear; Windows Update download cleanup; `C:\Windows\Temp` cleanup; `vssadmin` operations; `Remove-AppxPackage -AllUsers`; `Optimize-VHD`/`diskpart compact`; `SRSetRestorePointW`; reading Prefetch, BAM, Amcache, SRUM [all obs]; HKLM-installed app uninstallers; powercfg hibernate; Windows.old/$WINDOWS.~BT removal; deleting under `C:\Windows\Installer` and `Program Files`.

Not admin [obs]: enumerating Uninstall keys, `MsiEnumProducts`, `pnputil /enum-drivers`, reading `C:\Windows\Installer` and `SoftwareDistribution\Download` sizes, UserAssist, user caches, per-user Store removal, npm/pnpm/uv/pip/cargo/go/gradle/NuGet cleanup, WSL management by the user.

### E5. Riskiest findings

1. "Last used" has no dependable free source; UserAssist can be silently inactive (stale 9 months on the test box); BAM/Prefetch/SRUM/Amcache all need admin; LastAccess is polluted.
2. BCU's "silent NSIS" is UI automation, not `/S`; MSI-class uninstalls must be serialized; completion detection by process-tree is mandatory.
3. `C:\Windows\Installer` is often big (10+ GB), readable by anyone, tempting, and dangerous to prune without Windows Installer API correlation.
4. Licensing: BleachBit definitions GPL-3.0+, Winapp2 CC BY-SA 4.0, DriverStore Explorer GPL: port ideas, not code or data, unless the license is acceptable.
5. Project-artifact deletion dominates reclaimable space on dev machines; staleness and "sensitive path" guards matter more than any single cache path.
