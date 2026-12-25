//! Rule packs: places on Windows that hold reclaimable space, what each one is,
//! what removing it costs, and how VibeTree removes it.
//!
//! Every rule resolves to fixed locations under known folders. Callers pass rule ids,
//! never paths, so nothing outside these locations can be emptied through this module.
//! Project build folders (node_modules, target, .venv) are found from a scan instead;
//! see [`project_artifacts`].

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::Serialize;

use crate::model::{Tree, F_CLOUD, F_COMPRESSED, F_DIR, F_GONE, F_REPARSE, F_SPARSE};
use crate::{walk, win};

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Deleted for real. Tools recreate it on demand.
    Rebuildable,
    /// Deleted for real. Comes back only by downloading again (AI models).
    Redownload,
    /// Removed only through Windows' own tools.
    Permanent,
    /// Turns off or shrinks a Windows feature. It can be turned back on.
    Setting,
    /// Steps for the user to follow. VibeTree runs nothing.
    Guide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Empty the folders, optionally only files older than N hours.
    Contents { older_than_hours: i64 },
    /// Needs administrator rights; runs in the elevated helper.
    AdminContents { older_than_hours: i64 },
    /// Old driver packages, removed with `pnputil /delete-driver` (no /force).
    Drivers,
    /// Windows' component store cleanup (DISM, without /ResetBase).
    ComponentStore,
    /// Handled by Windows Disk Cleanup (Windows.old, previous update installs).
    DiskCleanup,
    /// Empty the Recycle Bin.
    RecycleBin,
    /// Opens a Windows tool from System32 where the user makes the change.
    Open { tool: &'static str, note: &'static str },
    /// Turns hibernation off (`powercfg /hibernate off`, administrator).
    Hibernation,
    /// Turns reserved storage off (DISM, administrator).
    ReservedStorage,
    /// Deletes the listed files (administrator).
    AdminFiles,
    /// Nothing to run: the item explains steps the user takes.
    Guide,
}

impl Action {
    /// Rules whose locations are files rather than folders.
    fn on_files(self) -> bool {
        matches!(self, Action::Hibernation | Action::AdminFiles | Action::Open { .. })
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Item {
    pub id: String,
    pub pack: &'static str,
    pub name: String,
    pub what: String,
    pub cost: String,
    pub how: String,
    pub tier: Tier,
    pub admin: bool,
    pub paths: Vec<String>,
    pub bytes: u64,
    pub files: u64,
    /// Pre-checked when the user stages the pack.
    pub suggested: bool,
    /// Extra lines for the inspector (e.g. old driver packages).
    pub details: Vec<Detail>,
    /// `bytes` is an estimate, not a measurement.
    pub estimate: bool,
    /// Can't be selected and run: the inspector shows `steps` instead.
    pub guide: bool,
    /// Commands for the user to run themselves.
    pub steps: Vec<String>,
    /// Bytes of this rule that another, narrower rule also removes: `(that rule's id, bytes)`.
    /// `bytes` keeps them, so a rule picked alone shows everything it removes; a total over
    /// several picked rules subtracts each overlap whose other rule is picked too.
    pub overlaps: Vec<(String, u64)>,
    #[serde(skip)]
    pub action: Action,
}

#[derive(Serialize, Clone, Debug)]
pub struct Detail {
    pub label: String,
    pub bytes: u64,
    pub note: String,
    /// For a Linux disk image that could be read: about how much of `bytes` compacting it gives
    /// back. `None` when that couldn't be measured, and for everything else.
    pub reclaimable: Option<u64>,
}

#[derive(Serialize, Clone, Copy)]
pub struct Pack {
    pub id: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
}

pub const PACKS: [Pack; 7] = [
    Pack { id: "dev", name: "Developer", desc: "Package caches and tool downloads" },
    Pack { id: "ai", name: "AI models", desc: "Local model weights from Ollama, Hugging Face and LM Studio" },
    Pack { id: "system", name: "System", desc: "Windows leftovers, cleaned only with Windows' own tools" },
    Pack { id: "windows", name: "Windows features", desc: "Space Windows sets aside for hibernation, updates, restore points and Linux" },
    Pack { id: "temp", name: "Temp & logs", desc: "Temporary files older than 24 hours, crash dumps, shader caches" },
    Pack { id: "browsers", name: "Browsers & chat apps", desc: "Disk caches only — never cookies, history or passwords" },
    Pack { id: "apps", name: "Creative & game tools", desc: "Preview and asset caches from Adobe, Unity, Unreal and Steam" },
];

struct Def {
    id: &'static str,
    pack: &'static str,
    name: &'static str,
    what: &'static str,
    cost: &'static str,
    how: &'static str,
    tier: Tier,
    suggested: bool,
    action: Action,
    /// Locations, with `%VAR%` expansion and one `*` wildcard segment allowed.
    paths: &'static [&'static str],
}

const C: Action = Action::Contents { older_than_hours: 0 };

const DEFS: &[Def] = &[
    // ---- developer ----
    Def { id: "npm", pack: "dev", name: "npm cache", what: "Packages npm has downloaded before.", cost: "The next install downloads them again.", how: "Empties %LOCALAPPDATA%\\npm-cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\npm-cache"] },
    Def { id: "yarn", pack: "dev", name: "Yarn cache", what: "Packages Yarn has downloaded before.", cost: "The next install downloads them again.", how: "Empties the Yarn cache folders", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Yarn\\Cache", "%LOCALAPPDATA%\\Yarn\\Berry\\cache"] },
    Def { id: "pnpm", pack: "dev", name: "pnpm store", what: "pnpm's shared package store. Projects hard-link into it.", cost: "Space only comes back for packages no project still links to. Projects and global tools that use pnpm's shared virtual store stop working until you install them again.", how: "Empties %LOCALAPPDATA%\\pnpm\\store", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\pnpm\\store", "%LOCALAPPDATA%\\pnpm-cache"] },
    Def { id: "bun", pack: "dev", name: "Bun cache", what: "Packages Bun has downloaded before.", cost: "The next install downloads them again.", how: "Empties ~\\.bun\\install\\cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%USERPROFILE%\\.bun\\install\\cache"] },
    Def { id: "pip", pack: "dev", name: "pip cache", what: "Wheels pip has downloaded or built.", cost: "Installs download or rebuild them again.", how: "Empties %LOCALAPPDATA%\\pip\\Cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\pip\\Cache"] },
    Def { id: "uv", pack: "dev", name: "uv cache", what: "Packages and Python builds uv has cached.", cost: "The next uv sync downloads them again.", how: "Empties %LOCALAPPDATA%\\uv\\cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\uv\\cache"] },
    Def { id: "cargo", pack: "dev", name: "Cargo registry cache", what: "Crate downloads and unpacked sources.", cost: "The next build downloads crates again.", how: "Empties ~\\.cargo\\registry\\cache and src", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%USERPROFILE%\\.cargo\\registry\\cache", "%USERPROFILE%\\.cargo\\registry\\src", "%USERPROFILE%\\.cargo\\git\\checkouts"] },
    Def { id: "nuget", pack: "dev", name: "NuGet packages", what: "The global NuGet package folder.", cost: "The next restore downloads packages again.", how: "Empties ~\\.nuget\\packages", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%USERPROFILE%\\.nuget\\packages", "%LOCALAPPDATA%\\NuGet\\v3-cache"] },
    Def { id: "gradle", pack: "dev", name: "Gradle caches", what: "Dependencies and build outputs Gradle has cached.", cost: "The next build downloads and rebuilds them.", how: "Empties ~\\.gradle\\caches and ~\\.gradle\\wrapper\\dists", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%USERPROFILE%\\.gradle\\caches", "%USERPROFILE%\\.gradle\\wrapper\\dists"] },
    Def { id: "maven", pack: "dev", name: "Maven repository", what: "Artifacts Maven has downloaded.", cost: "The next build downloads them again. Artifacts you put there yourself with mvn install must be built again.", how: "Empties ~\\.m2\\repository", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%USERPROFILE%\\.m2\\repository"] },
    Def { id: "go", pack: "dev", name: "Go caches", what: "Go's build cache and module download cache.", cost: "The next build recompiles and downloads.", how: "Empties %LOCALAPPDATA%\\go-build and ~\\go\\pkg\\mod", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\go-build", "%USERPROFILE%\\go\\pkg\\mod"] },
    Def { id: "playwright", pack: "dev", name: "Playwright, Puppeteer & Cypress browsers", what: "Browser and app builds these tools downloaded for testing.", cost: "Run `npx playwright install`, `npx puppeteer browsers install` or `npx cypress install` to get them back.", how: "Empties %LOCALAPPDATA%\\ms-playwright, %LOCALAPPDATA%\\Cypress\\Cache and ~\\.cache\\puppeteer", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\ms-playwright", "%USERPROFILE%\\.cache\\puppeteer", "%LOCALAPPDATA%\\Cypress\\Cache"] },
    // Not pre-commit's cache: it parks uncommitted changes there as `patch*` while hooks run, and
    // its database keeps pointing at the tools when their folders are emptied.
    Def { id: "node-gyp", pack: "dev", name: "node-gyp headers", what: "Node.js headers for building native modules.", cost: "The next native build downloads them again.", how: "Empties %LOCALAPPDATA%\\node-gyp\\Cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\node-gyp\\Cache"] },
    Def { id: "electron", pack: "dev", name: "Electron build caches", what: "Electron and electron-builder downloads.", cost: "The next packaging run downloads them again.", how: "Empties the electron caches", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\electron\\Cache", "%LOCALAPPDATA%\\electron-builder\\Cache"] },
    Def { id: "conda", pack: "dev", name: "conda package cache", what: "Package downloads conda keeps after installing them. Environments hard-link into it.", cost: "Environments that hard-link or copy their packages, as conda does by default, keep working. Ones set up with soft links break. Space only comes back for packages no environment still links to.", how: "Empties the pkgs folders of conda, Miniconda and Anaconda (like conda clean --force-pkgs-dirs)", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%USERPROFILE%\\.conda\\pkgs", "%USERPROFILE%\\miniconda3\\pkgs", "%USERPROFILE%\\anaconda3\\pkgs"] },
    Def { id: "rustup", pack: "dev", name: "rustup downloads", what: "Toolchain downloads rustup has already installed.", cost: "Nothing. Installed toolchains are not touched.", how: "Empties ~\\.rustup\\downloads and ~\\.rustup\\tmp", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%USERPROFILE%\\.rustup\\downloads", "%USERPROFILE%\\.rustup\\tmp"] },
    Def { id: "composer", pack: "dev", name: "Composer cache", what: "PHP packages Composer has downloaded before.", cost: "The next install downloads them again.", how: "Empties %LOCALAPPDATA%\\Composer", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Composer"] },
    Def { id: "deno", pack: "dev", name: "Deno cache", what: "Remote modules, npm packages and compiled code Deno has cached.", cost: "The next run downloads and compiles them again.", how: "Empties the deps, remote, npm and gen folders in %LOCALAPPDATA%\\deno. Data your scripts stored there (localStorage, Deno KV) stays.", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\deno\\deps", "%LOCALAPPDATA%\\deno\\remote", "%LOCALAPPDATA%\\deno\\npm", "%LOCALAPPDATA%\\deno\\gen"] },
    Def { id: "vcpkg", pack: "dev", name: "vcpkg binary cache", what: "C++ libraries vcpkg built before and kept for reuse.", cost: "The next install builds them again, which can take a while.", how: "Empties %LOCALAPPDATA%\\vcpkg\\archives", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\vcpkg\\archives"] },
    Def { id: "sccache", pack: "dev", name: "sccache", what: "Compiler outputs sccache keeps to speed up builds.", cost: "The next builds compile from scratch.", how: "Empties %LOCALAPPDATA%\\Mozilla\\sccache\\cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Mozilla\\sccache\\cache"] },
    Def { id: "jetbrains", pack: "dev", name: "JetBrains IDE caches", what: "Indexes and caches of IntelliJ, PyCharm, Rider, WebStorm and the other JetBrains IDEs.", cost: "Each project is indexed again the next time you open it, which can take a while.", how: "Empties the caches folder of each IDE version", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\JetBrains\\*\\caches"] },
    Def { id: "winget-pkg", pack: "dev", name: "Winget, Scoop & Chocolatey caches", what: "Installers and packages cached by Windows package managers.", cost: "The next reinstall downloads them again.", how: "Empties WinGet temp, Scoop cache, and Chocolatey cache folders", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%TEMP%\\WinGet", "%USERPROFILE%\\scoop\\cache", "%LOCALAPPDATA%\\Temp\\chocolatey"] },
    Def { id: "android-cache", pack: "dev", name: "Android SDK & build caches", what: "Android Studio and Gradle build-cache files.", cost: "The next Android build downloads or rebuilds them.", how: "Empties ~\\.android\\cache and ~\\.android\\build-cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%USERPROFILE%\\.android\\cache", "%USERPROFILE%\\.android\\build-cache"] },
    Def { id: "pub-poetry-ccache", pack: "dev", name: "Pub, Poetry & ccache", what: "Package and compiler caches for Flutter/Dart, Poetry, Coursier, MSYS2 and ccache.", cost: "The next install or compile downloads or rebuilds them.", how: "Empties Pub\\Cache\\hosted and git, pypoetry\\Cache\\cache and artifacts, ccache, Coursier and MSYS2 pacman pkg cache. Poetry's virtual environments stay.", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Pub\\Cache\\hosted", "%LOCALAPPDATA%\\Pub\\Cache\\git", "%LOCALAPPDATA%\\pypoetry\\Cache\\cache", "%LOCALAPPDATA%\\pypoetry\\Cache\\artifacts", "%LOCALAPPDATA%\\ccache", "%LOCALAPPDATA%\\Coursier\\Cache", "C:\\msys64\\var\\cache\\pacman\\pkg"] },
    // ---- AI models ----
    Def { id: "ollama", pack: "ai", name: "Ollama models", what: "Model weights you have pulled with Ollama.", cost: "Each model must be pulled again (often several GB). Models you made yourself with ollama create can't be pulled and are lost.", how: "Empties the blobs and manifests folders in ~\\.ollama\\models (or OLLAMA_MODELS)", tier: Tier::Redownload, suggested: false, action: C, paths: &["%USERPROFILE%\\.ollama\\models\\blobs", "%USERPROFILE%\\.ollama\\models\\manifests", "%OLLAMA_MODELS%\\blobs", "%OLLAMA_MODELS%\\manifests"] },
    Def { id: "hf", pack: "ai", name: "Hugging Face cache", what: "Models and datasets downloaded by transformers, diffusers and the HF CLI.", cost: "They download again the next time code asks for them.", how: "Empties the hub, datasets, xet, modules and assets caches in ~\\.cache\\huggingface (or HF_HOME / HUGGINGFACE_HUB_CACHE). Sign-in tokens and settings stay.", tier: Tier::Redownload, suggested: false, action: C, paths: &["%USERPROFILE%\\.cache\\huggingface\\hub", "%USERPROFILE%\\.cache\\huggingface\\datasets", "%USERPROFILE%\\.cache\\huggingface\\xet", "%USERPROFILE%\\.cache\\huggingface\\modules", "%USERPROFILE%\\.cache\\huggingface\\assets", "%HF_HOME%\\hub", "%HF_HOME%\\datasets", "%HF_HOME%\\xet", "%HF_HOME%\\modules", "%HF_HOME%\\assets", "%HUGGINGFACE_HUB_CACHE%\\models--*", "%HUGGINGFACE_HUB_CACHE%\\datasets--*", "%HUGGINGFACE_HUB_CACHE%\\spaces--*"] },
    Def { id: "lmstudio", pack: "ai", name: "LM Studio, Jan & Whisper models", what: "Local LLM weights downloaded by LM Studio, Jan and Whisper.", cost: "Download them again in each app. Models you copied in yourself are deleted too.", how: "Empties local model folders for LM Studio, Jan and Whisper", tier: Tier::Redownload, suggested: false, action: C, paths: &["%USERPROFILE%\\.lmstudio\\models", "%USERPROFILE%\\.cache\\lm-studio\\models", "%USERPROFILE%\\jan\\models", "%USERPROFILE%\\.cache\\whisper"] },
    Def { id: "ml-caches", pack: "ai", name: "PyTorch, Triton & CUDA compute caches", what: "Compiled ML kernels and model weights cached by PyTorch, Triton and NVIDIA CUDA.", cost: "Kernels recompile and weights redownload on the next run.", how: "Empties ~\\.cache\\torch, ~\\.triton\\cache and NVIDIA\\ComputeCache", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%USERPROFILE%\\.cache\\torch", "%USERPROFILE%\\.triton\\cache", "%APPDATA%\\NVIDIA\\ComputeCache"] },
    // ---- temp & logs ----
    Def { id: "temp-user", pack: "temp", name: "Your temp folder", what: "Files programs left in %TEMP%.", cost: "Nothing, for most programs. Files added or changed in the last 24 hours and files in use are skipped.", how: "Deletes files in %TEMP% older than 24 hours", tier: Tier::Rebuildable, suggested: true, action: Action::Contents { older_than_hours: 24 }, paths: &["%TEMP%"] },
    // Electron apps download updates here and leave the installer behind after using it, or after
    // the app is gone. Only `pending`: the copy above it makes the app's next update smaller.
    Def { id: "app-updates", pack: "temp", name: "Leftover app updates", what: "Update installers that apps such as Cursor, Notion and Beeper downloaded and never removed.", cost: "Nothing if the update is installed. An app that hasn't installed it yet downloads it again. Files from the last 24 hours are skipped.", how: "Deletes files older than 24 hours in the pending folder of each %LOCALAPPDATA%\\…-updater folder", tier: Tier::Rebuildable, suggested: true, action: Action::Contents { older_than_hours: 24 }, paths: &["%LOCALAPPDATA%\\*-updater\\pending"] },
    Def { id: "crashdumps", pack: "temp", name: "Crash dumps & error reports", what: "Memory dumps and Windows Error Reporting files from crashed programs.", cost: "You can't send these crash reports anymore.", how: "Empties CrashDumps and your WER folders", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\CrashDumps", "%LOCALAPPDATA%\\Microsoft\\Windows\\WER\\ReportArchive", "%LOCALAPPDATA%\\Microsoft\\Windows\\WER\\ReportQueue"] },
    Def { id: "shaders", pack: "temp", name: "GPU shader caches", what: "Compiled GPU shaders from DirectX, NVIDIA, AMD and Intel.", cost: "Games may stutter briefly while shaders recompile.", how: "Empties D3D, NVIDIA (Local & LocalLow), AMD and Intel shader caches", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\D3DSCache", "%LOCALAPPDATA%\\NVIDIA\\DXCache", "%LOCALAPPDATA%\\NVIDIA\\GLCache", "%USERPROFILE%\\AppData\\LocalLow\\NVIDIA\\PerDriverVersion\\DXCache", "%LOCALAPPDATA%\\AMD\\DxCache", "%LOCALAPPDATA%\\AMD\\DxcCache", "%LOCALAPPDATA%\\AMD\\GLCache", "%LOCALAPPDATA%\\AMD\\VkCache", "%LOCALAPPDATA%\\Intel\\ShaderCache", "%USERPROFILE%\\AppData\\LocalLow\\Intel\\ShaderCache"] },
    Def { id: "temp-windows", pack: "temp", name: "Windows temp folder", what: "Files left in C:\\Windows\\Temp by installers and services.", cost: "Nothing. Files from the last 24 hours and files in use are skipped.", how: "Deletes files in C:\\Windows\\Temp older than 24 hours (administrator)", tier: Tier::Rebuildable, suggested: true, action: Action::AdminContents { older_than_hours: 24 }, paths: &["%SystemRoot%\\Temp"] },
    Def { id: "inetcache", pack: "temp", name: "Windows web cache", what: "Web content cached by parts of Windows and by older apps that use its built-in web engine.", cost: "Nothing you'll notice. Files in use are skipped.", how: "Empties the folders in %LOCALAPPDATA%\\Microsoft\\Windows\\INetCache, except Content.Outlook (attachments you opened from Outlook) and Content.Word (Word's temporary copies)", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Microsoft\\Windows\\INetCache\\*"] },
    Def { id: "store-temp", pack: "temp", name: "Store app temp files", what: "Temporary files and web caches of apps installed from the Microsoft Store.", cost: "Nothing. Files added or changed in the last 24 hours and files in use are skipped. Each app's own data is not touched.", how: "Deletes files older than 24 hours in each app's TempState and AC\\INetCache folders", tier: Tier::Rebuildable, suggested: true, action: Action::Contents { older_than_hours: 24 }, paths: &["%LOCALAPPDATA%\\Packages\\*\\TempState", "%LOCALAPPDATA%\\Packages\\*\\AC\\INetCache\\*"] },
    Def { id: "dumps-system", pack: "temp", name: "System crash dumps", what: "Small dumps Windows saved after blue screens, and reports of drivers that stopped responding.", cost: "You can't analyze those crashes anymore.", how: "Empties Windows\\Minidump and Windows\\LiveKernelReports (administrator)", tier: Tier::Rebuildable, suggested: true, action: Action::AdminContents { older_than_hours: 0 }, paths: &["%SystemRoot%\\Minidump", "%SystemRoot%\\LiveKernelReports"] },
    Def { id: "memory-dmp", pack: "temp", name: "Full memory dump", what: "MEMORY.DMP, the whole memory of the PC saved during the last blue screen. It is often as big as your RAM.", cost: "You can't analyze that crash anymore.", how: "Deletes Windows\\MEMORY.DMP (administrator)", tier: Tier::Rebuildable, suggested: true, action: Action::AdminFiles, paths: &["%SystemRoot%\\MEMORY.DMP"] },
    Def { id: "cbs-logs", pack: "temp", name: "Windows servicing logs", what: "Logs of past Windows Update and component installs.", cost: "Older update problems can't be looked into. The current log is in use and kept.", how: "Deletes files in Windows\\Logs\\CBS older than 24 hours (administrator)", tier: Tier::Rebuildable, suggested: false, action: Action::AdminContents { older_than_hours: 24 }, paths: &["%SystemRoot%\\Logs\\CBS"] },
    // ---- browsers & chat ----
    Def { id: "chrome-ai", pack: "browsers", name: "Chrome's built-in AI model", what: "The Gemini Nano model Chrome downloads for writing help and other features that run on this PC.", cost: "Those features stop until Chrome downloads the model again, which it may do by itself. To keep it away, turn off on-device AI in Chrome's settings.", how: "Empties User Data\\OptGuideOnDeviceModel. Close Chrome first; files in use are skipped.", tier: Tier::Redownload, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\Google\\Chrome\\User Data\\OptGuideOnDeviceModel"] },
    Def { id: "chrome", pack: "browsers", name: "Chrome cache", what: "Web pages and GPU caches Chrome stored on disk.", cost: "Sites load a little slower the first time.", how: "Empties Cache, Code Cache, GPUCache and DawnCache in each profile", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Google\\Chrome\\User Data\\*\\Cache", "%LOCALAPPDATA%\\Google\\Chrome\\User Data\\*\\Code Cache", "%LOCALAPPDATA%\\Google\\Chrome\\User Data\\*\\GPUCache", "%LOCALAPPDATA%\\Google\\Chrome\\User Data\\*\\DawnCache"] },
    Def { id: "edge", pack: "browsers", name: "Edge cache", what: "Web pages and GPU caches Edge stored on disk.", cost: "Sites load a little slower the first time.", how: "Empties Cache, Code Cache, GPUCache and DawnCache in each profile", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Microsoft\\Edge\\User Data\\*\\Cache", "%LOCALAPPDATA%\\Microsoft\\Edge\\User Data\\*\\Code Cache", "%LOCALAPPDATA%\\Microsoft\\Edge\\User Data\\*\\GPUCache", "%LOCALAPPDATA%\\Microsoft\\Edge\\User Data\\*\\DawnCache"] },
    Def { id: "brave", pack: "browsers", name: "Brave cache", what: "Web pages and code Brave stored on disk.", cost: "Sites load a little slower the first time.", how: "Empties Cache and Code Cache in each profile", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\BraveSoftware\\Brave-Browser\\User Data\\*\\Cache", "%LOCALAPPDATA%\\BraveSoftware\\Brave-Browser\\User Data\\*\\Code Cache"] },
    Def { id: "web-offline", pack: "browsers", name: "Websites' offline copies", what: "What web apps saved in Chrome, Edge and Brave so they open fast or work offline.", cost: "Web apps download their files again. Anything one kept only for offline use, like saved videos or articles, is gone.", how: "Empties Service Worker\\CacheStorage in each profile", tier: Tier::Redownload, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\Google\\Chrome\\User Data\\*\\Service Worker\\CacheStorage", "%LOCALAPPDATA%\\Microsoft\\Edge\\User Data\\*\\Service Worker\\CacheStorage", "%LOCALAPPDATA%\\BraveSoftware\\Brave-Browser\\User Data\\*\\Service Worker\\CacheStorage"] },
    Def { id: "firefox", pack: "browsers", name: "Firefox, Zen & LibreWolf cache", what: "Firefox-family disk caches.", cost: "Sites load a little slower the first time.", how: "Empties cache2 in each profile", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Mozilla\\Firefox\\Profiles\\*\\cache2", "%LOCALAPPDATA%\\zen\\Profiles\\*\\cache2", "%LOCALAPPDATA%\\LibreWolf\\Profiles\\*\\cache2"] },
    Def { id: "chat", pack: "browsers", name: "Discord, Slack, Teams & Telegram caches", what: "Images and code these apps cached.", cost: "Chats reload images the first time.", how: "Empties each app's Cache and Code Cache", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%APPDATA%\\discord\\Cache", "%APPDATA%\\discord\\Code Cache", "%APPDATA%\\discordptb\\Cache", "%APPDATA%\\discordcanary\\Cache", "%APPDATA%\\Slack\\Cache", "%APPDATA%\\Slack\\Code Cache", "%APPDATA%\\Microsoft\\Teams\\Cache", "%LOCALAPPDATA%\\Packages\\MSTeams_8wekyb3d8bbwe\\LocalCache\\Microsoft\\MSTeams\\EBWebView\\Default\\Cache", "%APPDATA%\\Telegram Desktop\\tdata\\user_data\\cache"] },
    Def { id: "vscode", pack: "browsers", name: "VS Code & Insiders caches", what: "Cached web content and extension downloads in VS Code.", cost: "Nothing you'll notice.", how: "Empties Cache, CachedData and CachedExtensionVSIXs", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%APPDATA%\\Code\\Cache", "%APPDATA%\\Code\\CachedData", "%APPDATA%\\Code\\CachedExtensionVSIXs", "%APPDATA%\\Code\\Code Cache", "%APPDATA%\\Code - Insiders\\Cache", "%APPDATA%\\Code - Insiders\\CachedData", "%APPDATA%\\Code - Insiders\\Code Cache"] },
    Def { id: "spotify", pack: "browsers", name: "Spotify cache", what: "Songs Spotify streamed and kept.", cost: "Songs stream again. Downloaded playlists are not touched.", how: "Empties %LOCALAPPDATA%\\Spotify\\Data", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Spotify\\Data"] },
    Def { id: "opera-vivaldi", pack: "browsers", name: "Opera, Vivaldi & Arc cache", what: "Web pages and code Opera, Vivaldi and Arc cached on disk.", cost: "Sites load a little slower the first time.", how: "Empties each browser's Cache folders", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Opera Software\\Opera Stable\\Cache", "%LOCALAPPDATA%\\Opera Software\\Opera GX Stable\\Cache", "%LOCALAPPDATA%\\Vivaldi\\User Data\\*\\Cache", "%LOCALAPPDATA%\\Packages\\TheBrowserCompany.Arc_ttt1ap7aakyb4\\LocalCache\\Local\\Arc\\User Data\\*\\Cache"] },
    Def { id: "cursor", pack: "browsers", name: "Cursor & Windsurf caches", what: "Cached web content and extension downloads in these VS Code-based editors.", cost: "Nothing you'll notice.", how: "Empties Cache, CachedData and CachedExtensionVSIXs", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%APPDATA%\\Cursor\\Cache", "%APPDATA%\\Cursor\\CachedData", "%APPDATA%\\Cursor\\CachedExtensionVSIXs", "%APPDATA%\\Cursor\\Code Cache", "%APPDATA%\\Windsurf\\Cache", "%APPDATA%\\Windsurf\\CachedData", "%APPDATA%\\Windsurf\\CachedExtensionVSIXs", "%APPDATA%\\Windsurf\\Code Cache"] },
    // ---- creative & game tools ----
    Def { id: "adobe-media", pack: "apps", name: "Adobe media cache", what: "Audio and video previews Premiere Pro, After Effects and Audition made for imported media.", cost: "They are made again when you open a project, which takes a while for big ones.", how: "Empties Adobe\\Common\\Media Cache Files, Media Cache and Peak Files", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%APPDATA%\\Adobe\\Common\\Media Cache Files", "%APPDATA%\\Adobe\\Common\\Media Cache", "%APPDATA%\\Adobe\\Common\\Peak Files"] },
    Def { id: "creative-caches", pack: "apps", name: "DaVinci Resolve, CapCut & Figma caches", what: "Render caches and temporary media previews kept by creative apps.", cost: "Projects regenerate render caches when reopened.", how: "Empties DaVinci CacheClip, CapCut cache and Figma caches", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%USERPROFILE%\\Videos\\CacheClip", "%LOCALAPPDATA%\\CapCut\\User Data\\Cache", "%APPDATA%\\Figma\\Cache", "%APPDATA%\\Figma\\Code Cache"] },
    Def { id: "unity", pack: "apps", name: "Unity package & Asset Store cache", what: "Packages and downloaded Asset Store packages kept by Unity.", cost: "Projects and Asset Store downloads fetch them again when needed.", how: "Empties %LOCALAPPDATA%\\Unity\\cache and %APPDATA%\\Unity\\Asset Store-5.x", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\Unity\\cache", "%APPDATA%\\Unity\\Asset Store-5.x"] },
    Def { id: "unreal-ddc", pack: "apps", name: "Unreal Engine shared cache", what: "Shaders and assets Unreal Engine compiled, shared between projects.", cost: "The next time you open a project it compiles them again, which can take a long time.", how: "Empties UnrealEngine\\Common\\DerivedDataCache and per-version DDC folders", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%LOCALAPPDATA%\\UnrealEngine\\Common\\DerivedDataCache", "%LOCALAPPDATA%\\UnrealEngine\\*\\DerivedDataCache"] },
    Def { id: "steam-web", pack: "apps", name: "Steam web & launcher caches", what: "Store pages and web caches kept by Steam, Epic Games, Battle.net, GOG, EA and Ubisoft.", cost: "Launcher pages load a little slower the first time, and store pages may ask you to sign in again. Games are not touched.", how: "Empties launcher webcache folders", tier: Tier::Rebuildable, suggested: true, action: C, paths: &["%LOCALAPPDATA%\\Steam\\htmlcache", "%LOCALAPPDATA%\\EpicGamesLauncher\\Saved\\webcache_4430", "%LOCALAPPDATA%\\EpicGamesLauncher\\Saved\\webcache", "%LOCALAPPDATA%\\Battle.net\\Cache", "%LOCALAPPDATA%\\GOG.com\\Galaxy\\webcache", "%LOCALAPPDATA%\\Electronic Arts\\EA Desktop\\cache", "%LOCALAPPDATA%\\Ubisoft Game Launcher\\cache"] },
    Def { id: "steam-shaders", pack: "apps", name: "Steam shader cache", what: "Pre-compiled Steam game shaders.", cost: "Games may recompile shaders on next launch.", how: "Empties Steam\\steamapps\\shadercache", tier: Tier::Rebuildable, suggested: false, action: C, paths: &["%ProgramFiles(x86)%\\Steam\\steamapps\\shadercache"] },
    // ---- Windows features ----
    Def { id: "hibernation", pack: "windows", name: "Hibernation file", what: "hiberfil.sys holds the contents of memory while the PC hibernates. Fast Startup uses it too.", cost: "Hibernate stops working and so does Fast Startup, so starting the PC from off can take a few seconds longer. To keep Fast Startup with a smaller file, run powercfg /h /type reduced as administrator instead.", how: "powercfg /hibernate off (administrator). Turn it back on with powercfg /hibernate on.", tier: Tier::Setting, suggested: false, action: Action::Hibernation, paths: &["%SystemDrive%\\hiberfil.sys"] },
    Def { id: "reserved-storage", pack: "windows", name: "Reserved storage", what: "Space Windows keeps free for updates, temporary files and caches, so updates don't fail on a full drive. VibeTree can't tell without administrator rights whether it is still on.", cost: "Updates can fail when the drive is nearly full. Windows refuses while an update is being installed.", how: "DISM /Online /Set-ReservedStorageState /State:Disabled (administrator). Turn it back on with /State:Enabled.", tier: Tier::Setting, suggested: false, action: Action::ReservedStorage, paths: &[] },
    Def { id: "restore-points", pack: "windows", name: "System restore points", what: "Snapshots of Windows system files, so you can undo a bad driver or update. They can use up to the limit set for each drive. VibeTree can't measure them without administrator rights.", cost: "Deleting them means you can't roll back to those points.", how: "Opens System Protection, where you can lower the limit or delete restore points with Configure.", tier: Tier::Setting, suggested: false, action: Action::Open { tool: "SystemPropertiesProtection.exe", note: "System Protection opened. Choose a drive, then Configure to lower the limit or delete restore points." }, paths: &[] },
    Def { id: "page-file", pack: "windows", name: "Page file", what: "pagefile.sys and swapfile.sys extend memory onto the disk. Windows sizes them to the RAM in use.", cost: "Making it smaller can make apps crash or refuse to open when memory runs low. Letting Windows manage it is best for most PCs.", how: "Opens Performance Options. The page file is under Advanced → Virtual memory → Change.", tier: Tier::Setting, suggested: false, action: Action::Open { tool: "SystemPropertiesPerformance.exe", note: "Performance Options opened. The page file is under Advanced → Virtual memory → Change." }, paths: &["%SystemDrive%\\pagefile.sys", "%SystemDrive%\\swapfile.sys"] },
    Def { id: "virtual-disks", pack: "windows", name: "WSL and Docker virtual disks", what: "Linux distributions in WSL and Docker Desktop store their files in .vhdx disk images. These grow as Linux uses space but don't shrink on their own when files are deleted inside.", cost: "The WSL steps delete nothing: they give back space Linux no longer uses. The Docker step deletes its build cache. Back up anything important first.", how: "VibeTree doesn't run these. Follow the steps below, with Docker Desktop and your WSL apps closed.", tier: Tier::Guide, suggested: false, action: Action::Guide, paths: &[] },
    // ---- system ----
    Def { id: "windows-old", pack: "system", name: "Previous Windows installation", what: "Windows.old, kept so you can roll back the last Windows upgrade.", cost: "You lose the ability to go back to the previous version of Windows.", how: "Opens Windows Disk Cleanup (Clean up system files → Previous Windows installation)", tier: Tier::Permanent, suggested: false, action: Action::DiskCleanup, paths: &["%SystemDrive%\\Windows.old"] },
    Def { id: "wu-download", pack: "system", name: "Windows Update downloads", what: "Update packages Windows downloaded, both installed ones and any waiting to install.", cost: "Windows downloads again anything it still needs, including an update that was waiting.", how: "Empties SoftwareDistribution\\Download (administrator)", tier: Tier::Rebuildable, suggested: true, action: Action::AdminContents { older_than_hours: 0 }, paths: &["%SystemRoot%\\SoftwareDistribution\\Download"] },
    Def { id: "delivery-opt", pack: "system", name: "Delivery Optimization cache", what: "Update pieces Windows shares with other PCs.", cost: "Nothing. Windows rebuilds it when needed.", how: "Empties the Delivery Optimization cache (administrator)", tier: Tier::Rebuildable, suggested: true, action: Action::AdminContents { older_than_hours: 0 }, paths: &["%SystemRoot%\\ServiceProfiles\\NetworkService\\AppData\\Local\\Microsoft\\Windows\\DeliveryOptimization\\Cache", "%SystemRoot%\\SoftwareDistribution\\DeliveryOptimization"] },
    Def { id: "wer-system", pack: "system", name: "System error reports", what: "Crash reports Windows keeps for all users.", cost: "You can't send these reports anymore.", how: "Empties ProgramData\\Microsoft\\Windows\\WER (administrator)", tier: Tier::Rebuildable, suggested: true, action: Action::AdminContents { older_than_hours: 0 }, paths: &["%ProgramData%\\Microsoft\\Windows\\WER\\ReportArchive", "%ProgramData%\\Microsoft\\Windows\\WER\\ReportQueue"] },
    Def { id: "drivers", pack: "system", name: "Old driver versions", what: "Windows keeps every driver package it has installed so it can roll back. These have a newer version of the same driver installed.", cost: "You lose the ability to roll back these drivers. Windows refuses to remove any driver a device is using.", how: "pnputil /delete-driver <package> (no /force). A restore point is made first.", tier: Tier::Permanent, suggested: false, action: Action::Drivers, paths: &["%SystemRoot%\\System32\\DriverStore\\FileRepository"] },
    Def { id: "winsxs", pack: "system", name: "Superseded components", what: "Old versions of Windows components replaced by updates.", cost: "Installed updates can still be uninstalled. Takes several minutes.", how: "DISM /Online /Cleanup-Image /StartComponentCleanup (without /ResetBase)", tier: Tier::Permanent, suggested: false, action: Action::ComponentStore, paths: &[] },
    Def { id: "recycle", pack: "system", name: "Recycle Bin", what: "Files you deleted earlier.", cost: "They can't be restored afterwards.", how: "Empties the Recycle Bin on every drive", tier: Tier::Permanent, suggested: false, action: Action::RecycleBin, paths: &[] },
];

/// Expands `%VAR%`. Known folders come from Windows itself, not the environment: a user
/// can set their own `SystemRoot` or `LOCALAPPDATA`, and an elevated process inherits it.
/// Every other variable comes from the environment: `%TEMP%`, and the tool locations
/// `%OLLAMA_MODELS%`, `%HF_HOME%` and `%HUGGINGFACE_HUB_CACHE%`. That is one reason the user
/// rules refuse to run elevated (see `cleanup_run`).
pub fn expand(p: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = p;
    while let Some(a) = rest.find('%') {
        out.push_str(&rest[..a]);
        let after = &rest[a + 1..];
        let b = after.find('%')?;
        let var = &after[..b];
        out.push_str(&match system_var(var) {
            Some(v) => v?,
            None => std::env::var(var).ok()?,
        });
        rest = &after[b + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// `Some` for the variables that name known folders; the inner `None` when Windows doesn't know it.
fn system_var(var: &str) -> Option<Option<String>> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_RoamingAppData};
    Some(match var.to_ascii_lowercase().as_str() {
        "systemroot" | "windir" => Some(win::windows_dir()),
        "systemdrive" => Some(win::windows_dir().chars().take(2).collect()),
        "programdata" | "allusersprofile" => win::known_folder(&FOLDERID_ProgramData),
        "programfiles" => win::known_folder(&FOLDERID_ProgramFiles),
        "programfiles(x86)" => win::known_folder(&FOLDERID_ProgramFilesX86),
        "userprofile" => win::known_folder(&FOLDERID_Profile),
        "localappdata" => win::known_folder(&FOLDERID_LocalAppData),
        "appdata" => win::known_folder(&FOLDERID_RoamingAppData),
        _ => return None,
    })
}

/// True when `p` is an existing directory that is NOT a junction or symlink.
fn is_real_dir(p: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(p) else { return false };
    if !m.is_dir() {
        return false;
    }
    use std::os::windows::fs::MetadataExt;
    if m.file_attributes() & 0x400 == 0 {
        return true;
    }
    // Reparse point directory: allow only non-link reparse points (e.g., OneDrive).
    let mut w = win::long_path(&p.to_string_lossy());
    w.push(0);
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    let Some(h) = win::Handle::valid(h) else { return false };
    walk::link_state(&h) == Some((true, false))
}

/// Folder names a `*` segment never matches: what is in them is the user's, not a cache.
/// `Content.Outlook` holds attachments opened from Outlook (and edits made to them);
/// `Content.Word` holds Word's temporary copies, which recovering an unsaved document can need.
const WILDCARD_NEVER: &[&str] = &["Content.Outlook", "Content.Word"];

/// Expands a location against existing non-link folders. The first segment may be a
/// `%VAR%`; any later segment may be `*`, which matches each folder there. Every segment
/// after the first is checked as it is joined, so a junction or symlink at a wildcard match
/// or anywhere further along is never followed. A segment may also hold one `*` beside other
/// text (`models--*`, `*-updater`), which matches folders whose names start and end that way.
fn resolve(pattern: &str) -> Vec<PathBuf> {
    let mut segs = pattern.split('\\').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else { return vec![] };
    let Some(base) = (if first.starts_with('%') { expand(first) } else { Some(format!("{first}\\")) }) else { return vec![] };
    let base = PathBuf::from(base.replace('/', "\\"));
    if !is_real_dir(&base) {
        return vec![];
    }
    let mut cur = vec![base];
    for seg in segs {
        let mut next = Vec::new();
        for c in &cur {
            if let Some((prefix, suffix)) = seg.to_lowercase().split_once('*') {
                let Ok(rd) = std::fs::read_dir(c) else { continue };
                for e in rd.flatten() {
                    let name = e.file_name();
                    if !name.to_string_lossy().to_lowercase().strip_prefix(prefix).is_some_and(|rest| rest.ends_with(suffix)) {
                        continue;
                    }
                    if WILDCARD_NEVER.iter().any(|n| name.to_string_lossy().eq_ignore_ascii_case(n)) {
                        continue;
                    }
                    let q = c.join(name);
                    if is_real_dir(&q) {
                        next.push(q);
                    }
                }
            } else {
                let q = c.join(seg);
                if is_real_dir(&q) {
                    next.push(q);
                }
            }
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur
}

/// Case-insensitive, separators unified, no trailing backslash: for comparing locations.
fn norm_key(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Drops repeats (any case) and locations inside another one in the list, so nothing is
/// measured or emptied twice. Keeps the first spelling seen.
fn dedup_nested(paths: Vec<String>) -> Vec<String> {
    let mut keyed: Vec<(String, String)> = paths.into_iter().map(|p| (norm_key(&p), p.trim_end_matches('\\').to_string())).collect();
    // Sorted, a parent comes right before what is inside it.
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.dedup_by(|b, a| a.0 == b.0);
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, p) in keyed {
        if !out.iter().any(|(o, _)| under(&k, o)) {
            out.push((k, p));
        }
    }
    out.into_iter().map(|(_, p)| p).collect()
}

/// A rule's existing locations: folders, or files for the rules that act on files.
fn locations(d: &Def) -> Vec<String> {
    let mut paths: Vec<String> = if d.action.on_files() {
        d.paths.iter().filter_map(|p| expand(p)).filter(|p| Path::new(p).is_file()).collect()
    } else {
        d.paths.iter().flat_map(|p| resolve(p)).map(|p| p.to_string_lossy().into_owned()).collect()
    };
    if d.id == "hf" {
        // A cache variable pointed at Hugging Face's home would empty the sign-in tokens too.
        paths.retain(|p| !["token", "stored_tokens"].iter().any(|t| Path::new(p).join(t).exists()));
    }
    dedup_nested(paths)
}

/// Allocated bytes on disk for a single file (works for sparse/compressed `.vhdx` and open
/// system files like `hiberfil.sys` / `pagefile.sys`).
pub fn file_bytes(p: &str) -> u64 {
    use windows_sys::Win32::Storage::FileSystem::{GetCompressedFileSizeW, INVALID_FILE_SIZE};
    let mut w = win::long_path(p);
    w.push(0);
    let mut hi = 0u32;
    let lo = unsafe { GetCompressedFileSizeW(w.as_ptr(), &mut hi) };
    if lo != INVALID_FILE_SIZE || win::last_error() == 0 {
        return ((hi as u64) << 32) | lo as u64;
    }
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Windows' own figure for reserved storage, when it shipped with it. Only an estimate: whether
/// it is still on needs administrator rights to ask.
fn reserved_storage() -> u64 {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let Ok(k) = winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\ReserveManager", KEY_READ | KEY_WOW64_64KEY) else { return 0 };
    if k.get_value::<u32, _>("ShippedWithReserves").unwrap_or(0) != 1 {
        return 0;
    }
    let q = |n: &str| k.get_value::<u64, _>(n).unwrap_or(0);
    q("BaseHardReserveSize") + q("BaseSoftReserveSize") + q("HardReserveAdjustment")
}

/// A Linux disk image: what it belongs to, where it is, how big it is.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualDisk {
    pub label: String,
    /// The WSL distribution's name, for `wsl --manage`; empty for Docker's own disks.
    pub distro: String,
    pub path: String,
    pub bytes: u64,
}

/// WSL distributions registered for this user (from Lxss) and Docker Desktop's disks.
pub fn virtual_disks() -> Vec<VirtualDisk> {
    use winreg::enums::HKEY_CURRENT_USER;
    let mut out: Vec<VirtualDisk> = Vec::new();
    if let Ok(lxss) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Lxss") {
        for g in lxss.enum_keys().flatten() {
            let Ok(k) = lxss.open_subkey(&g) else { continue };
            let name: String = k.get_value("DistributionName").unwrap_or_default();
            let base: String = k.get_value("BasePath").unwrap_or_default();
            let base = base.strip_prefix("\\\\?\\").unwrap_or(&base).trim_end_matches('\\').to_string();
            let path = format!("{base}\\ext4.vhdx");
            let bytes = file_bytes(&path);
            if !name.is_empty() && bytes > 0 {
                let docker = name.to_ascii_lowercase().starts_with("docker-desktop");
                out.push(VirtualDisk { label: if docker { format!("Docker Desktop ({name})") } else { format!("WSL: {name}") }, distro: if docker { String::new() } else { name }, path, bytes });
            }
        }
    }
    if let Some(docker) = expand("%LOCALAPPDATA%\\Docker\\wsl") {
        for sub in std::fs::read_dir(&docker).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(sub.path()).into_iter().flatten().flatten() {
                let p = f.path();
                let is_vhdx = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vhdx"));
                let path = p.to_string_lossy().into_owned();
                if is_vhdx && !out.iter().any(|d| d.path.eq_ignore_ascii_case(&path)) {
                    out.push(VirtualDisk { label: "Docker Desktop".into(), distro: String::new(), bytes: file_bytes(&path), path });
                }
            }
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out
}

/// What to run for each disk: `fstrim` marks what Linux no longer uses, then diskpart gives it
/// back to Windows. Not `--set-sparse`: WSL has refused it for corrupting disks.
pub fn disk_steps(disks: &[VirtualDisk]) -> Vec<String> {
    let mut steps = Vec::new();
    for d in disks.iter().filter(|d| !d.distro.is_empty()) {
        let n = if d.distro.contains(' ') { format!("\"{}\"", d.distro) } else { d.distro.clone() };
        steps.push(format!("wsl -d {n} -u root fstrim -av"));
    }
    if disks.iter().any(|d| d.distro.is_empty()) {
        steps.push("docker builder prune   (deletes Docker's build cache; images, containers and volumes stay)".into());
    }
    steps.push("wsl --shutdown   (quit Docker Desktop first)".into());
    steps.push("diskpart   (as administrator; then type the lines below for each disk)".into());
    for d in disks {
        steps.push(format!("select vdisk file=\"{}\"", d.path));
        steps.push("compact vdisk".into());
    }
    steps.push("exit".into());
    steps
}

/// Finds and measures every rule's locations. With a scan of the same drive, sizes come
/// from the scan where possible; otherwise each folder is measured on disk, in parallel.
pub fn scan(tree: Option<&Tree>, now: i64) -> Vec<Item> {
    scan_rules(tree, now, |_| true)
}

/// [`scan`] without the old drivers. Windows' driver tool takes longer than every other rule
/// together (8 s or more), so the page shows these first and adds [`drivers_item`] later.
pub fn scan_without_drivers(tree: Option<&Tree>, now: i64) -> Vec<Item> {
    scan_rules(tree, now, |d| d.action != Action::Drivers)
}

/// The old drivers rule alone, if there are any.
pub fn drivers_item(now: i64) -> Option<Item> {
    scan_rules(None, now, |d| d.action == Action::Drivers).pop()
}

fn scan_rules(tree: Option<&Tree>, now: i64, wanted: impl Fn(&Def) -> bool + Sync) -> Vec<Item> {
    let mut items: Vec<Item> = DEFS
        .par_iter()
        .filter(|d| wanted(d))
        .filter_map(|d| {
            let mut paths = locations(d);
            let cutoff = match d.action {
                Action::Contents { older_than_hours: h } | Action::AdminContents { older_than_hours: h } if h > 0 => now - h * 3600,
                _ => 0,
            };
            let mut details = Vec::new();
            let mut steps = Vec::new();
            let (mut bytes, mut files) = (0u64, 0u64);
            match d.action {
                a if a.on_files() => {
                    for p in &paths {
                        bytes += file_bytes(p);
                        files += 1;
                    }
                }
                Action::ReservedStorage => bytes = reserved_storage(),
                Action::Guide => {
                    let disks = virtual_disks();
                    let gives: Vec<Option<u64>> = disks.par_iter().map(|v| crate::vdisk::inspect(&v.path).ok().map(|u| u.reclaimable)).collect();
                    for (v, give) in disks.iter().zip(gives) {
                        // What can come back, or the whole file while that isn't known.
                        bytes += give.unwrap_or(v.bytes);
                        details.push(Detail { label: v.label.clone(), bytes: v.bytes, note: v.path.clone(), reclaimable: give });
                    }
                    paths = disks.iter().map(|v| v.path.clone()).collect();
                    files = disks.len() as u64;
                    if !disks.is_empty() {
                        steps = disk_steps(&disks);
                    }
                }
                Action::RecycleBin => {
                    let (b, n) = recycle_bin_size();
                    bytes = b;
                    files = n;
                }
                Action::ComponentStore => {}
                Action::Drivers => {
                    let olds = old_drivers();
                    for o in &olds {
                        bytes += o.bytes;
                        details.push(Detail { label: format!("{} {}", o.original, o.version), bytes: o.bytes, note: o.published.clone(), reclaimable: None });
                    }
                }
                _ => {
                    for p in &paths {
                        let (b, n) = measured(tree, p, cutoff);
                        bytes += b;
                        files += n;
                    }
                }
            }
            // Restore points and the component store can't be measured from here.
            let keep = bytes > 0 || matches!(d.action, Action::ComponentStore) || d.id == "restore-points";
            keep.then(|| Item {
                id: d.id.into(),
                pack: d.pack,
                name: d.name.into(),
                what: d.what.into(),
                cost: d.cost.into(),
                how: d.how.into(),
                tier: d.tier,
                admin: matches!(d.action, Action::AdminContents { .. } | Action::Drivers | Action::ComponentStore | Action::DiskCleanup | Action::Hibernation | Action::ReservedStorage | Action::AdminFiles),
                paths,
                bytes,
                files,
                suggested: d.suggested,
                details,
                estimate: matches!(d.action, Action::ReservedStorage | Action::Guide),
                guide: matches!(d.action, Action::Guide),
                steps,
                overlaps: Vec::new(),
                action: d.action,
            })
        })
        .collect();
    record_overlaps(&mut items, tree, now);
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    items
}

/// The files a folder rule would delete, older than its cutoff if it has one.
fn cutoff_of(a: Action, now: i64) -> Option<i64> {
    match a {
        Action::Contents { older_than_hours: h } | Action::AdminContents { older_than_hours: h } => Some(if h > 0 { now - h * 3600 } else { 0 }),
        _ => None,
    }
}

/// A folder one rule empties can sit inside another rule's (WinGet's cache inside %TEMP%).
/// Records those bytes on the wider rule as an overlap with the narrower one, so a total over
/// both picked rules can count them once. The wider rule's own size still includes them.
fn record_overlaps(items: &mut [Item], tree: Option<&Tree>, now: i64) {
    let owned: Vec<(usize, String, String, String)> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| cutoff_of(it.action, now).is_some())
        .flat_map(|(i, it)| it.paths.iter().map(move |p| (i, it.id.clone(), norm_key(p), p.clone())))
        .collect();
    for (i, it) in items.iter_mut().enumerate() {
        let Some(cutoff) = cutoff_of(it.action, now) else { continue };
        let mine: Vec<String> = it.paths.iter().map(|p| norm_key(p)).collect();
        let mut done: Vec<&str> = Vec::new();
        for (j, other, q, path) in &owned {
            if *j != i && !done.contains(&q.as_str()) && mine.iter().any(|m| m != q && under(q, m)) {
                done.push(q);
                let (b, _) = measured(tree, path, cutoff);
                let b = b.min(it.bytes);
                if b > 0 {
                    match it.overlaps.iter_mut().find(|(id, _)| id == other) {
                        Some((_, x)) => *x = x.saturating_add(b),
                        None => it.overlaps.push((other.clone(), b)),
                    }
                }
            }
        }
    }
}

fn measured(tree: Option<&Tree>, path: &str, cutoff: i64) -> (u64, u64) {
    if cutoff == 0 {
        if let Some(t) = tree {
            if let Some(i) = t.find_path(path) {
                if !t.is_gone(i) {
                    return (t.alloc(i), t.files(i) as u64);
                }
            }
        }
    }
    walk::measure(path, cutoff)
}

/// Looks up a rule by id (for running it).
pub fn rule(id: &str) -> Option<(Action, Vec<String>)> {
    let d = DEFS.iter().find(|d| d.id == id)?;
    Some((d.action, locations(d)))
}

/// Deletes the listed files, each checked by [`guard`]. Returns (freed, deleted, skipped).
pub fn delete_files(paths: &[String]) -> anyhow::Result<walk::DeleteReport> {
    let mut r = walk::DeleteReport::default();
    for p in paths {
        guard(p)?;
        // Already gone (or unreadable): nothing to do for this one, the rest still go.
        let Ok(m) = std::fs::symlink_metadata(p) else {
            r.skipped += 1;
            continue;
        };
        anyhow::ensure!(m.is_file(), "refusing to delete {p}: not a plain file");
        // What the file takes on disk, read before it goes.
        let bytes = file_bytes(p);
        match std::fs::remove_file(p) {
            Ok(()) => {
                r.freed += bytes;
                r.deleted += 1;
            }
            Err(_) => r.skipped += 1,
        }
    }
    Ok(r)
}

/// A rule's display name, like "Windows temp files".
pub fn rule_name(id: &str) -> Option<&'static str> {
    DEFS.iter().find(|d| d.id == id).map(|d| d.name)
}

/// The folder directly under LocalAppData or AppData that each developer, AI-model and temp
/// rule cleans, like `("LOCALAPPDATA", "npm-cache")`: tools' own caches rather than an app's
/// data, so never a leftover of an uninstalled app.
pub fn tool_folders() -> Vec<(&'static str, &'static str)> {
    DEFS.iter()
        .filter(|d| matches!(d.pack, "dev" | "ai" | "temp"))
        .flat_map(|d| d.paths.iter())
        .filter_map(|p| {
            let (var, rest) = p.strip_prefix('%')?.split_once("%\\")?;
            Some((var, rest.split('\\').next()?))
        })
        .collect()
}

/// Empties a user-level rule's folders. Admin rules are refused here.
pub fn run_user_rule(id: &str, now: i64) -> anyhow::Result<walk::DeleteReport> {
    let (action, paths) = rule(id).ok_or_else(|| anyhow::anyhow!("unknown rule {id}"))?;
    let Action::Contents { older_than_hours } = action else { anyhow::bail!("{id} needs administrator rights") };
    run_contents(&paths, older_than_hours, now, false)
}

/// Empties each folder. `strict` is for the elevated helper; see [`walk::delete_contents`].
pub fn run_contents(paths: &[String], older_than_hours: i64, now: i64, strict: bool) -> anyhow::Result<walk::DeleteReport> {
    let cutoff = if older_than_hours > 0 { now - older_than_hours * 3600 } else { 0 };
    let mut total = walk::DeleteReport::default();
    for p in paths {
        guard(p)?;
        let r = walk::delete_contents(p, cutoff, strict)?;
        total.freed += r.freed;
        total.deleted += r.deleted;
        total.skipped += r.skipped;
    }
    Ok(total)
}

/// Last line of defence: never empty a drive root, a profile root, Windows itself, a folder that
/// holds any of them, or installers' records (see [`crate::protect::never_empty`]), and only plain absolute paths (no `..`, no device paths).
fn guard(p: &str) -> anyhow::Result<()> {
    let plain = win::plain_path(p).replace('/', "\\");
    let norm = plain.trim_end_matches('\\').to_ascii_lowercase();
    let bytes = norm.as_bytes();
    let absolute = (bytes.len() > 3 && bytes[1] == b':' && bytes[2] == b'\\' && bytes[0].is_ascii_alphabetic()) || norm.starts_with("\\\\");
    anyhow::ensure!(absolute, "refusing to empty {p}: not an absolute path");
    anyhow::ensure!(!norm.starts_with("\\\\.\\") && !norm.starts_with("\\\\?\\"), "refusing to empty {p}: device path");
    for seg in norm.split('\\').skip(1) {
        anyhow::ensure!(seg != ".." && seg != ".", "refusing to empty {p}: unusual path segment {seg}");
    }
    if let Some(why) = crate::protect::never_empty(p) {
        anyhow::bail!("refusing to empty {p}: {why}");
    }
    Ok(())
}

// ---- Recycle Bin ----

fn recycle_bin_size() -> (u64, u64) {
    recycle_bin_size_on(None)
}

/// Bytes and items in the Recycle Bin of one drive (`C:`), or of all of them.
pub fn recycle_bin_size_on(drive: Option<&str>) -> (u64, u64) {
    use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info: SHQUERYRBINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHQUERYRBINFO>() as u32;
    let root = drive.map(|d| win::wide_nul(&format!("{}\\", d.trim_end_matches('\\'))));
    let hr = unsafe { SHQueryRecycleBinW(root.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()), &mut info) };
    if hr == 0 {
        (info.i64Size as u64, info.i64NumItems as u64)
    } else {
        (0, 0)
    }
}

pub fn empty_recycle_bin() -> anyhow::Result<()> {
    use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
    let hr = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
    anyhow::ensure!(hr == 0 || hr == 0x8000FFFFu32 as i32, "couldn't empty the Recycle Bin ({hr:#x})");
    Ok(())
}

// ---- drivers ----

#[derive(Debug, Clone, Serialize)]
pub struct DriverPkg {
    /// oemNN.inf
    pub published: String,
    pub original: String,
    pub provider: String,
    pub class: String,
    pub date: String,
    pub version: String,
    pub bytes: u64,
}

/// Runs `pnputil.exe` from System32 with no window and returns its output.
fn pnputil(args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(format!("{}\\pnputil.exe", win::system_dir())).args(args).creation_flags(0x0800_0000).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Driver packages that have a newer package with the same original name, provider and class,
/// and that no device uses, including devices that are unplugged right now. If Windows can't
/// say which packages devices use, nothing is offered.
pub fn old_drivers() -> Vec<DriverPkg> {
    let Some(text) = pnputil(&["/enum-drivers"]) else { return vec![] };
    let Some(bound) = pnputil(&["/enum-devices"]).map(|t| bound_drivers(&t)).filter(|b| !b.is_empty()) else { return vec![] };
    let pkgs: Vec<DriverPkg> = parse_pnputil(&text);
    let mut groups: std::collections::HashMap<(String, String, String), Vec<DriverPkg>> = Default::default();
    for p in pkgs {
        groups.entry((p.original.to_ascii_lowercase(), p.provider.to_ascii_lowercase(), p.class.to_ascii_lowercase())).or_default().push(p);
    }
    let repo = expand("%SystemRoot%\\System32\\DriverStore\\FileRepository").unwrap_or_default();
    let folders: Vec<PathBuf> = std::fs::read_dir(&repo).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    let mut old = Vec::new();
    for (_, mut v) in groups {
        if v.len() < 2 {
            continue;
        }
        // Unparseable versions would make "newest" arbitrary.
        if v.iter().any(|p| version_key(&p.version).iter().all(|&n| n == 0)) {
            continue;
        }
        v.sort_by(|a, b| version_key(&b.version).cmp(&version_key(&a.version)).then_with(|| date_key(&b.date).cmp(&date_key(&a.date))).then_with(|| a.published.cmp(&b.published)));
        for mut p in v.into_iter().skip(1) {
            if bound.contains(&p.published.to_ascii_lowercase()) {
                continue;
            }
            p.bytes = driver_folder_bytes(&folders, &p);
            old.push(p);
        }
    }
    old.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    old
}

/// The `oemNN.inf` each device (present or not) is installed with, from `pnputil /enum-devices`.
/// Only the unindented `Driver Name:` line of each device block is its installed driver.
pub fn bound_drivers(text: &str) -> std::collections::HashSet<String> {
    text.lines()
        .filter(|l| l.starts_with("Driver Name:"))
        .filter_map(|l| l.split_once(':').map(|(_, v)| v.trim().to_ascii_lowercase()))
        .filter(|v| v.starts_with("oem"))
        .collect()
}

/// A driver date as (year, month, day), so dates sort by time rather than as text.
/// pnputil prints `MM/DD/YYYY`; `YYYY-MM-DD` and day-first dates (first part over 12) are
/// read too. `None` (sorts oldest) when it isn't a date.
fn date_key(d: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = d.trim().split(['/', '-', '.']).collect();
    let [a, b, c] = parts[..] else { return None };
    let n = |s: &str| s.trim().parse::<u32>().ok();
    let (y, m, day) = if a.trim().len() == 4 {
        (n(a)?, n(b)?, n(c)?)
    } else {
        let (x, z, y) = (n(a)?, n(b)?, n(c)?);
        if x > 12 && z <= 12 {
            (y, z, x)
        } else {
            (y, x, z)
        }
    };
    ((1..=12).contains(&m) && (1..=31).contains(&day)).then_some((y, m, day))
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|x| x.trim().parse().unwrap_or(0)).collect()
}

/// pnputil prints `Key: value` blocks separated by blank lines. Keys are localized on
/// non-English Windows; there nothing parses and no drivers are offered.
pub fn parse_pnputil(text: &str) -> Vec<DriverPkg> {
    let mut out = Vec::new();
    for block in text.split("\n\r\n").flat_map(|b| b.split("\n\n")) {
        let kv: Vec<(String, String)> = block
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let get = |key: &str| kv.iter().find(|(k, _)| k.starts_with(key)).map(|(_, v)| v.clone());
        let (Some(published), Some(original)) = (get("published name"), get("original name")) else { continue };
        if !published.to_ascii_lowercase().starts_with("oem") {
            continue;
        }
        let dv = get("driver version").unwrap_or_default();
        let (date, version) = dv.split_once(' ').map(|(a, b)| (a.to_string(), b.trim().to_string())).unwrap_or((String::new(), dv.clone()));
        out.push(DriverPkg { published, original, provider: get("provider name").unwrap_or_default(), class: get("class name").unwrap_or_default(), date, version, bytes: 0 });
    }
    out
}

/// Finds the FileRepository folder holding this exact package (name prefix + matching DriverVer).
fn driver_folder_bytes(folders: &[PathBuf], p: &DriverPkg) -> u64 {
    let prefix = format!("{}_", p.original.to_ascii_lowercase());
    for f in folders {
        let name = f.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if !name.starts_with(&prefix) {
            continue;
        }
        if inf_version(&f.join(&p.original)).as_deref() == Some(p.version.as_str()) {
            return walk::measure(&f.to_string_lossy(), 0).0;
        }
    }
    0
}

fn inf_version(inf: &Path) -> Option<String> {
    let bytes = std::fs::read(inf).ok()?;
    // INFs are UTF-16LE (with BOM) or ANSI.
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        String::from_utf16_lossy(&bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let line = text.lines().find(|l| l.trim_start().to_ascii_lowercase().starts_with("driverver"))?;
    let v = line.split_once('=')?.1;
    let v = v.split(';').next()?;
    Some(v.split(',').nth(1)?.trim().to_string())
}

// ---- project build folders ----

#[derive(Serialize, Clone, Debug)]
pub struct Artifact {
    pub id: u32,
    pub kind: &'static str,
    pub project: String,
    pub project_path: String,
    pub path: String,
    pub bytes: u64,
    pub files: u32,
    /// Newest change to the project's own files, outside the build folder.
    pub touched: i64,
    pub git: bool,
    /// Empty when nothing in the project says how to get it back.
    pub rebuild: &'static str,
    /// Optional warning shown in the inspector (e.g. Unity Library re-import time).
    pub caution: &'static str,
    /// Whether "Select untouched 3+ months" may auto-select this folder.
    pub auto_stale: bool,
}

struct ArtifactDef {
    dir: &'static str,
    /// Required sibling file/folder marker (supports `*.ext` suffix globs).
    marker: &'static str,
    /// Optional second required sibling marker.
    marker2: Option<&'static str>,
    /// Optional required file inside the artifact folder itself (e.g. `CMakeCache.txt`).
    inside: Option<&'static str>,
    rebuild: &'static str,
    caution: &'static str,
    auto_stale: bool,
}

const ARTIFACTS: &[ArtifactDef] = &[
    ArtifactDef { dir: "node_modules", marker: "package.json", marker2: None, inside: None, rebuild: "npm install", caution: "", auto_stale: true },
    ArtifactDef { dir: "target", marker: "Cargo.toml", marker2: None, inside: None, rebuild: "cargo build", caution: "", auto_stale: true },
    ArtifactDef { dir: "target", marker: "pom.xml", marker2: None, inside: None, rebuild: "mvn compile", caution: "", auto_stale: true },
    ArtifactDef { dir: ".venv", marker: "pyproject.toml", marker2: None, inside: None, rebuild: "uv sync", caution: "", auto_stale: true },
    ArtifactDef { dir: "venv", marker: "requirements.txt", marker2: None, inside: None, rebuild: "pip install -r requirements.txt", caution: "", auto_stale: true },
    ArtifactDef { dir: ".next", marker: "package.json", marker2: None, inside: None, rebuild: "next build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".nuxt", marker: "package.json", marker2: None, inside: None, rebuild: "nuxt build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".svelte-kit", marker: "package.json", marker2: None, inside: None, rebuild: "vite build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".turbo", marker: "package.json", marker2: None, inside: None, rebuild: "turbo run build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".parcel-cache", marker: "package.json", marker2: None, inside: None, rebuild: "parcel build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".angular", marker: "package.json", marker2: None, inside: None, rebuild: "ng build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".vite", marker: "package.json", marker2: None, inside: None, rebuild: "vite build", caution: "", auto_stale: true },
    ArtifactDef { dir: "dist", marker: "package.json", marker2: Some(".git"), inside: None, rebuild: "npm run build", caution: "Only delete if your build output isn't kept outside git.", auto_stale: false },
    ArtifactDef { dir: ".gradle", marker: "build.gradle", marker2: None, inside: None, rebuild: "gradle build", caution: "", auto_stale: true },
    ArtifactDef { dir: "build", marker: "build.gradle", marker2: None, inside: None, rebuild: "gradle build", caution: "", auto_stale: true },
    ArtifactDef { dir: "build", marker: "build.gradle.kts", marker2: None, inside: None, rebuild: "gradle build", caution: "", auto_stale: true },
    ArtifactDef { dir: "build", marker: "CMakeLists.txt", marker2: None, inside: Some("CMakeCache.txt"), rebuild: "cmake --build build", caution: "", auto_stale: true },
    ArtifactDef { dir: "Pods", marker: "Podfile", marker2: None, inside: None, rebuild: "pod install", caution: "", auto_stale: true },
    ArtifactDef { dir: "Library", marker: "Assets", marker2: Some("ProjectSettings"), inside: None, rebuild: "Open project in Unity", caution: "Close Unity first; next open re-imports all assets (can take 15–60 min).", auto_stale: false },
    ArtifactDef { dir: "Intermediate", marker: "*.uproject", marker2: None, inside: None, rebuild: "Open project in Unreal Engine", caution: "Close Unreal Editor first.", auto_stale: true },
    ArtifactDef { dir: "DerivedDataCache", marker: "*.uproject", marker2: None, inside: None, rebuild: "Open project in Unreal Engine", caution: "Shaders and assets recompile on next open.", auto_stale: true },
    ArtifactDef { dir: ".godot", marker: "project.godot", marker2: None, inside: None, rebuild: "Open project in Godot", caution: "", auto_stale: true },
    ArtifactDef { dir: "obj", marker: "*.csproj", marker2: None, inside: Some("project.assets.json"), rebuild: "dotnet build", caution: "", auto_stale: true },
    ArtifactDef { dir: "obj", marker: "*.fsproj", marker2: None, inside: Some("project.assets.json"), rebuild: "dotnet build", caution: "", auto_stale: true },
    ArtifactDef { dir: ".vs", marker: "*.sln", marker2: None, inside: None, rebuild: "Open solution in Visual Studio", caution: "", auto_stale: true },
    ArtifactDef { dir: ".dart_tool", marker: "pubspec.yaml", marker2: None, inside: None, rebuild: "flutter pub get", caution: "", auto_stale: true },
    ArtifactDef { dir: "__pycache__", marker: "*.py", marker2: None, inside: None, rebuild: "Python regenerates automatically", caution: "", auto_stale: true },
    ArtifactDef { dir: ".pytest_cache", marker: "pyproject.toml", marker2: None, inside: None, rebuild: "pytest", caution: "", auto_stale: true },
    ArtifactDef { dir: ".mypy_cache", marker: "pyproject.toml", marker2: None, inside: None, rebuild: "mypy", caution: "", auto_stale: true },
    ArtifactDef { dir: ".ruff_cache", marker: "pyproject.toml", marker2: None, inside: None, rebuild: "ruff check", caution: "", auto_stale: true },
];

fn wide_eq_ascii_ci(w: &[u16], ascii: &str) -> bool {
    let b = ascii.as_bytes();
    if w.len() != b.len() {
        return false;
    }
    w.iter().zip(b.iter()).all(|(&u, &c)| u < 128 && (u as u8).eq_ignore_ascii_case(&c))
}

fn wide_ends_with_ascii_ci(w: &[u16], suffix: &str) -> bool {
    let b = suffix.as_bytes();
    w.len() >= b.len() && wide_eq_ascii_ci(&w[w.len() - b.len()..], suffix)
}

fn marker_matches(name: &str, marker: &str) -> bool {
    if let Some(ext) = marker.strip_prefix('*') {
        name.len() > ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
    } else {
        name.eq_ignore_ascii_case(marker)
    }
}

pub fn is_artifact_name(name: &str) -> bool {
    ARTIFACTS.iter().any(|a| a.dir.eq_ignore_ascii_case(name))
}

fn is_artifact_name_wide(w: &[u16]) -> bool {
    ARTIFACTS.iter().any(|a| wide_eq_ascii_ci(w, a.dir))
}

/// The build-folder rule `c` matches inside its parent folder, if any: a real folder (not a
/// link) with a build-folder name and the project's marker file beside it.
fn artifact_rule(t: &Tree, c: u32, sibling_names: &[String]) -> Option<&'static ArtifactDef> {
    if t.flags(c) & (F_DIR | F_REPARSE | F_GONE) != F_DIR {
        return None;
    }
    let w = t.name_wide(c);
    for a in ARTIFACTS {
        if !wide_eq_ascii_ci(w, a.dir) {
            continue;
        }
        let m1 = sibling_names.iter().any(|n| marker_matches(n, a.marker))
            || ((a.dir == ".venv" || a.dir == "venv") && t.children(c).any(|g| t.flags(g) & F_GONE == 0 && wide_eq_ascii_ci(t.name_wide(g), "pyvenv.cfg")));
        if !m1 {
            continue;
        }
        if let Some(m2) = a.marker2 {
            if !sibling_names.iter().any(|n| marker_matches(n, m2)) {
                continue;
            }
        }
        if let Some(in_file) = a.inside {
            if !t.children(c).any(|g| t.flags(g) & F_GONE == 0 && wide_eq_ascii_ci(t.name_wide(g), in_file)) {
                continue;
            }
        }
        return Some(a);
    }
    None
}

/// How a Python environment comes back, from the files beside it: the command, a warning, and
/// whether it may be picked for the user. Only a list of its packages makes it safe to pick.
/// `pyproject.toml` alone often holds nothing but tool settings.
fn venv_rebuild(names: &[String]) -> (&'static str, &'static str, bool) {
    let has = |n: &str| names.iter().any(|x| x.eq_ignore_ascii_case(n));
    const LISTED: [(&str, &str); 5] = [("uv.lock", "uv sync"), ("poetry.lock", "poetry install"), ("pdm.lock", "pdm install"), ("Pipfile.lock", "pipenv sync"), ("requirements.txt", "pip install -r requirements.txt")];
    if let Some((_, cmd)) = LISTED.iter().find(|(f, _)| has(f)) {
        return (cmd, "", true);
    }
    if has("pyproject.toml") {
        return ("uv sync", "Packages that pyproject.toml doesn't list are gone for good.", false);
    }
    ("", "Nothing in the project lists the packages in it, so you would have to remember them and install them again.", false)
}

fn live_names(t: &Tree, d: u32) -> Vec<String> {
    t.children(d).filter(|&c| t.flags(c) & F_GONE == 0).map(|c| t.name(c)).collect()
}

/// Checks again, just before deleting, that node `c` is a build folder [`project_artifacts`]
/// would offer: a folder (not a link) with a build-folder name, its project's marker file
/// beside it, not inside another build folder, and still at `path`.
pub fn confirm_artifact(t: &Tree, c: u32, path: &str) -> Result<(), &'static str> {
    if c == 0 || c as usize >= t.len() || t.is_gone(c) {
        return Err("No longer in the scan");
    }
    if !t.path(c).eq_ignore_ascii_case(path) {
        return Err("The scan changed since you chose this; review again");
    }
    if crate::protect::is_installed_software(path) {
        return Err("Part of an installed program");
    }
    let parent = t.parent(c);
    if artifact_rule(t, c, &live_names(t, parent)).is_none() {
        return Err("Not a project build folder");
    }
    let mut a = parent;
    while a != crate::model::NONE && a != 0 {
        let up = t.parent(a);
        if up != crate::model::NONE && artifact_rule(t, a, &live_names(t, up)).is_some() {
            return Err("Inside another build folder");
        }
        a = up;
    }
    Ok(())
}

/// Checks the folder on disk, right before deleting it: still a real folder with its project's
/// marker file beside it. The scan can be hours old, or a file saved on another day.
pub fn confirm_artifact_on_disk(path: &str) -> Result<(), &'static str> {
    const CHANGED: &str = "The folder changed since the scan. Scan again and review";
    let p = Path::new(path);
    if crate::protect::is_installed_software(path) {
        return Err("Part of an installed program");
    }
    if !is_real_dir(p) {
        return Err("The folder isn't there anymore");
    }
    let names = |d: &Path| -> Vec<String> { std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect() };
    let (Some(parent), Some(name)) = (p.parent(), p.file_name().map(|n| n.to_string_lossy().into_owned())) else { return Err(CHANGED) };
    let (beside, inside) = (names(parent), names(p));
    let has = |v: &[String], m: &str| v.iter().any(|n| marker_matches(n, m));
    let ok = ARTIFACTS.iter().filter(|a| a.dir.eq_ignore_ascii_case(&name)).any(|a| {
        (has(&beside, a.marker) || (matches!(a.dir, ".venv" | "venv") && has(&inside, "pyvenv.cfg"))) && a.marker2.is_none_or(|m| has(&beside, m)) && a.inside.is_none_or(|m| has(&inside, m))
    });
    if ok {
        Ok(())
    } else {
        Err(CHANGED)
    }
}

/// Build folders inside projects, found from a scan. Nested ones (inside another
/// node_modules or target) are skipped, and so is installed software: the `node_modules` of a
/// global npm package or an editor extension is part of that program. Zero-allocation fast path for directories without
/// any candidate artifact folder name.
pub fn project_artifacts(t: &Tree) -> Vec<Artifact> {
    let mut out = Vec::new();
    let mut stack = vec![0u32];
    while let Some(d) = stack.pop() {
        let mut has_cand = false;
        for c in t.children(d) {
            let f = t.flags(c);
            if f & (F_DIR | F_REPARSE | F_GONE) == F_DIR && is_artifact_name_wide(t.name_wide(c)) {
                has_cand = true;
                break;
            }
        }
        if !has_cand {
            for c in t.children(d) {
                let f = t.flags(c);
                if f & (F_DIR | F_REPARSE | F_GONE) != F_DIR {
                    continue;
                }
                let w = t.name_wide(c);
                if !wide_eq_ascii_ci(w, "$recycle.bin") && !wide_eq_ascii_ci(w, "windows") && !wide_eq_ascii_ci(w, "system volume information") {
                    stack.push(c);
                }
            }
            continue;
        }
        let kids: Vec<u32> = t.children(d).filter(|&c| t.flags(c) & F_GONE == 0).collect();
        let names: Vec<String> = kids.iter().map(|&c| t.name(c)).collect();
        for &c in &kids {
            if t.flags(c) & F_DIR == 0 {
                continue;
            }
            if t.flags(c) & F_REPARSE != 0 {
                continue; // a link: never offered, never entered
            }
            let named = is_artifact_name_wide(t.name_wide(c));
            match artifact_rule(t, c, &names) {
                Some(_) if crate::protect::is_installed_software(&t.path(c)) => {}
                Some(rule) => {
                    let kind = rule.dir;
                    let mut rebuild = rule.rebuild;
                    if kind == "node_modules" {
                        if names.iter().any(|n| n == "pnpm-lock.yaml") {
                            rebuild = "pnpm install";
                        } else if names.iter().any(|n| n == "yarn.lock") {
                            rebuild = "yarn install";
                        } else if names.iter().any(|n| n == "bun.lockb" || n == "bun.lock") {
                            rebuild = "bun install";
                        }
                    }
                    let (mut caution, mut auto_stale) = (rule.caution, rule.auto_stale);
                    if matches!(kind, ".venv" | "venv") {
                        (rebuild, caution, auto_stale) = venv_rebuild(&names);
                    }
                    let touched = kids.iter().filter(|&&s| s != c).map(|&s| t.mtime(s)).max().unwrap_or(0);
                    out.push(Artifact {
                        id: c,
                        kind,
                        project: t.name(d),
                        project_path: t.path(d),
                        path: t.path(c),
                        bytes: t.alloc(c),
                        files: t.files(c),
                        touched,
                        git: names.iter().any(|n| n == ".git"),
                        rebuild,
                        caution,
                        auto_stale,
                    });
                }
                // Not a project's: a global install (`<node>\node_modules`). The packages in it
                // are installed programs, so their own node_modules aren't build folders.
                None if wide_eq_ascii_ci(t.name_wide(c), "node_modules") => {}
                None if named => stack.push(c), // same name but not a project build folder: keep looking inside
                None => {
                    let w = t.name_wide(c);
                    if !wide_eq_ascii_ci(w, "$recycle.bin") && !wide_eq_ascii_ci(w, "windows") && !wide_eq_ascii_ci(w, "system volume information") && !wide_ends_with_ascii_ci(w, ".git") {
                        stack.push(c);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out
}

// ---- suggestions from a scan: compression and OneDrive ----

/// A folder the scan suggests doing something reversible with: compressing it with NTFS
/// compression, or letting OneDrive keep its old files online only.
#[derive(Serialize, Clone, Debug)]
pub struct Suggestion {
    /// "compress" or "online".
    pub kind: &'static str,
    pub id: u32,
    pub name: String,
    pub path: String,
    /// What it should free: an estimate for compression, the local bytes for OneDrive.
    pub bytes: u64,
    /// The folder's size on disk now.
    pub size: u64,
    /// Files the action would touch.
    pub files: u32,
    /// For compression: the files that would actually be compressed (big enough, and not
    /// already compressed or in a compressed format). 0 for other kinds.
    pub compress_files: u32,
    /// Newest change inside.
    pub touched: i64,
    pub note: String,
}

const DAY: i64 = 86_400;
/// Folders unchanged for this long are left alone by whoever wrote them.
const STALE_DAYS: i64 = 180;
const MIB: u64 = 1 << 20;
/// A folder must be this big, and hold this much that compresses well, to be worth it.
const COMPRESS_MIN: u64 = 512 * MIB;
const COMPRESSIBLE_MIN: u64 = 256 * MIB;
/// The estimate must free at least this much...
const COMPRESS_SAVE_MIN: u64 = 256 * MIB;
/// ...and the files it counts must average at least this size: compressing a million tiny
/// files takes many minutes and frees next to nothing.
const COMPRESS_AVG_MIN: u64 = 16 * 1024;
/// NTFS compression (LZNT1) typically halves text, code and uncompressed media; a little
/// less is promised: each file is expected to keep 3/5 of its size, rounded up to a cluster.
const COMPRESS_KEEP: (u64, u64) = (3, 5);
/// OneDrive folders with at least this much old, local data are listed.
const ONLINE_MIN: u64 = 100 * MIB;

/// File types that NTFS compression shrinks well: text, code, logs, uncompressed images and
/// sound, program files and databases. Already-compressed types (zip, jpg, mp4, docx…) aren't here.
fn compresses_well(ext: &str) -> bool {
    matches!(
        ext,
        "txt" | "log" | "csv" | "tsv" | "json" | "xml" | "html" | "htm" | "css" | "js" | "mjs" | "md" | "sql" | "svg" | "yaml" | "yml" | "toml" | "ini" | "cfg"
            | "rs" | "py" | "c" | "cc" | "cpp" | "h" | "hpp" | "cs" | "java" | "go" | "rb" | "php" | "ts" | "tsx" | "jsx" | "ipynb" | "map"
            | "bmp" | "tif" | "tiff" | "wav" | "aif" | "aiff" | "psd" | "raw"
            | "exe" | "dll" | "pdb" | "obj" | "lib" | "o" | "a" | "rlib" | "rmeta" | "class" | "etl" | "evtx" | "dmp"
            | "db" | "sqlite" | "mdb" | "accdb" | "dbf" | "bak"
    )
}

/// Extensions whose contents are already compressed, so NTFS compression gains nothing.
/// Programs (exe, dll) are not here: they usually shrink.
const PACKED_EXT: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "jxl", "mp3", "aac", "m4a", "ogg", "flac", "opus", "wma", "mp4", "m4v", "mkv", "avi", "mov", "webm", "wmv", "zip", "7z",
    "rar", "gz", "tgz", "xz", "txz", "zst", "bz2", "lz4", "lzma", "cab", "msi", "msix", "msixbundle", "appx", "appxbundle", "nupkg", "whl", "jar", "apk", "docx", "xlsx", "pptx", "odt", "ods",
    "odp", "epub", "pdf", "woff", "woff2", "vhdx", "iso",
];

/// Rounds `n` up to whole clusters.
fn round_up(n: u64, cluster: u64) -> u64 {
    n.div_ceil(cluster.max(1)).saturating_mul(cluster.max(1))
}

/// Whether compressing a file can free anything: it takes more than two clusters (8 KiB when
/// the cluster size is unknown, `cluster == 0`) and its format isn't compressed already.
pub fn compressible_file(name: &str, alloc: u64, cluster: u64) -> bool {
    let floor = if cluster == 0 { 8 * 1024 } else { cluster.saturating_mul(2) };
    if alloc <= floor {
        return false;
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => !PACKED_EXT.iter().any(|p| ext.eq_ignore_ascii_case(p)),
        _ => true,
    }
}

/// What compressing one file of `alloc` bytes on disk should free, by [`COMPRESS_KEEP`].
fn compress_saving(alloc: u64, cluster: u64) -> u64 {
    let cluster = if cluster == 0 { 4096 } else { cluster };
    alloc.saturating_sub(round_up(alloc / COMPRESS_KEEP.1 * COMPRESS_KEEP.0 + alloc % COMPRESS_KEEP.1 * COMPRESS_KEEP.0 / COMPRESS_KEEP.1, cluster))
}

/// The cluster size of the volume holding `path` (a drive path like `D:\x`), or 0 when
/// Windows can't say.
pub fn cluster_size(path: &str) -> u64 {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
    let p = win::plain_path(path).replace('/', "\\");
    let b = p.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return 0;
    }
    let root = win::wide_nul(&format!("{}:\\", &p[..1]));
    let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    if unsafe { GetDiskFreeSpaceW(root.as_ptr(), &mut spc, &mut bps, &mut free, &mut total) } == 0 {
        return 0;
    }
    spc as u64 * bps as u64
}

/// Folders a person keeps data in, as opposed to Windows, programs and app data that is
/// written all the time. Compared lowercased, without the trailing backslash.
fn system_prefixes() -> Vec<String> {
    ["%SystemRoot%", "%ProgramFiles%", "%ProgramFiles(x86)%", "%ProgramData%", "%LOCALAPPDATA%", "%APPDATA%"]
        .iter()
        .filter_map(|v| expand(v))
        .map(|s| s.trim_end_matches('\\').to_ascii_lowercase())
        .collect()
}

fn under(path_lower: &str, prefix: &str) -> bool {
    path_lower == prefix || (path_lower.starts_with(prefix) && path_lower.as_bytes().get(prefix.len()) == Some(&b'\\'))
}

/// Per folder, over its files that compress well, aren't compressed already and are worth
/// compressing ([`compressible_file`]): their bytes on disk, the estimated saving, and how
/// many there are. Ids are in preorder (a parent before its children), so one backwards
/// pass sums them.
struct Compressible {
    bytes: Vec<u64>,
    saving: Vec<u64>,
    files: Vec<u32>,
}

fn compressible(t: &Tree, cluster: u64) -> Compressible {
    let n = t.len();
    let mut c = Compressible { bytes: vec![0; n], saving: vec![0; n], files: vec![0; n] };
    for i in (1..n as u32).rev() {
        let f = t.flags(i);
        if f & (F_GONE | F_REPARSE) != 0 {
            continue;
        }
        let k = i as usize;
        if f & F_DIR == 0 {
            let skip = F_COMPRESSED | crate::model::F_WOF | F_SPARSE | F_CLOUD | crate::model::F_LINK_ALIAS;
            let a = t.alloc(i);
            if f & skip == 0 && crate::analyze::ext_of(t.name_wide(i)).is_some_and(|e| compresses_well(e.as_str())) && compressible_file(&t.name(i), a, cluster) {
                c.bytes[k] += a;
                c.saving[k] += compress_saving(a, cluster);
                c.files[k] += 1;
            }
        }
        let p = t.parent(i);
        if p != crate::model::NONE {
            let p = p as usize;
            c.bytes[p] += c.bytes[k];
            c.saving[p] += c.saving[k];
            c.files[p] += c.files[k];
        }
    }
    c
}

/// Why a folder can't be compressed by VibeTree, if it can't.
fn compress_refusal(t: &Tree, i: u32, prefixes: &[String], onedrive: &[String]) -> Option<&'static str> {
    if t.flags(i) & F_COMPRESSED != 0 && t.flags(i) & F_DIR != 0 {
        return Some("Already compressed");
    }
    place_refusal(t, i, prefixes, onedrive)
}

/// Why VibeTree won't change compression in a folder at all: not a real folder, too broad,
/// or Windows', a program's, app data or OneDrive.
fn place_refusal(t: &Tree, i: u32, prefixes: &[String], onedrive: &[String]) -> Option<&'static str> {
    let f = t.flags(i);
    if f & F_DIR == 0 || f & (F_REPARSE | F_GONE) != 0 {
        return Some("Not a folder");
    }
    let lower = t.path(i).trim_end_matches('\\').to_ascii_lowercase();
    // A drive, the profile itself or a folder directly in it (Documents, Desktop…) is too broad.
    let profile = expand("%USERPROFILE%").unwrap_or_default().trim_end_matches('\\').to_ascii_lowercase();
    if lower.len() <= 3 || lower == profile || (!profile.is_empty() && t.parent(i) != crate::model::NONE && t.path(t.parent(i)).trim_end_matches('\\').eq_ignore_ascii_case(&profile)) {
        return Some("Too broad");
    }
    if prefixes.iter().any(|p| under(&lower, p)) || onedrive.iter().any(|p| under(&lower, p)) {
        return Some("Windows, program or OneDrive folder");
    }
    let name = t.name(i).to_ascii_lowercase();
    if name == "$recycle.bin" || name == "system volume information" || lower.contains("\\appdata\\") {
        return Some("System folder");
    }
    None
}

/// Folders that haven't changed in six months and hold a lot that NTFS compression shrinks.
/// The highest such folder is offered, not each folder inside it.
pub fn compress_candidates(t: &Tree, now: i64) -> Vec<Suggestion> {
    compress_candidates_with(t, now, &system_prefixes(), &onedrive_roots(), cluster_size(&t.meta.root_path))
}

fn compress_candidates_with(t: &Tree, now: i64, prefixes: &[String], onedrive: &[String], cluster: u64) -> Vec<Suggestion> {
    if t.is_empty() {
        return vec![];
    }
    let cb = compressible(t, cluster);
    let cutoff = now - STALE_DAYS * DAY;
    let mut out = Vec::new();
    let mut stack = vec![0u32];
    while let Some(d) = stack.pop() {
        for c in t.children(d) {
            let f = t.flags(c);
            if f & F_DIR == 0 || f & (F_REPARSE | F_GONE) != 0 || t.alloc(c) < COMPRESS_MIN {
                continue;
            }
            let k = c as usize;
            let (good, saving, n) = (cb.bytes[k], cb.saving[k], cb.files[k]);
            let ok = t.mtime(c) > 0
                && t.mtime(c) < cutoff
                && good >= COMPRESSIBLE_MIN
                && good * 2 >= t.alloc(c)
                && saving >= COMPRESS_SAVE_MIN
                && n > 0
                && good / n as u64 >= COMPRESS_AVG_MIN;
            match compress_refusal(t, c, prefixes, onedrive) {
                None if ok => out.push(Suggestion {
                    kind: "compress",
                    id: c,
                    name: t.name(c),
                    path: t.path(c),
                    bytes: saving,
                    size: t.alloc(c),
                    files: t.files(c),
                    compress_files: n,
                    touched: t.mtime(c),
                    note: format!("{} of it is text, code, logs, programs or uncompressed media, which usually shrinks by about half.", crate::findings::size(good)),
                }),
                Some("Windows, program or OneDrive folder" | "Already compressed" | "System folder") => {}
                _ => stack.push(c),
            }
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out.truncate(100);
    out
}

/// Checks again, just before compressing, that `id` still names that folder and that
/// it may be compressed.
pub fn confirm_compress(t: &Tree, id: u32, path: &str) -> Result<(), &'static str> {
    if id == 0 || id as usize >= t.len() || t.is_gone(id) {
        return Err("No longer in the scan");
    }
    if !t.path(id).eq_ignore_ascii_case(path) {
        return Err("The scan changed since you chose this; review again");
    }
    compress_refusal(t, id, &system_prefixes(), &onedrive_roots()).map_or(Ok(()), Err)
}

/// Checks again, just before uncompressing, that `id` still names that folder and that it
/// is one VibeTree would compress: the same refusals as [`confirm_compress`], except that
/// being compressed already is the point.
pub fn confirm_uncompress(t: &Tree, id: u32, path: &str) -> Result<(), &'static str> {
    if id == 0 || id as usize >= t.len() || t.is_gone(id) {
        return Err("No longer in the scan");
    }
    if !t.path(id).eq_ignore_ascii_case(path) {
        return Err("The scan changed since you chose this; review again");
    }
    place_refusal(t, id, &system_prefixes(), &onedrive_roots()).map_or(Ok(()), Err)
}

/// This user's OneDrive folders (personal and work or school), lowercased.
pub fn onedrive_roots() -> Vec<String> {
    use winreg::enums::HKEY_CURRENT_USER;
    let mut out = Vec::new();
    if let Ok(acc) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Microsoft\\OneDrive\\Accounts") {
        for a in acc.enum_keys().flatten() {
            if let Ok(k) = acc.open_subkey(&a) {
                let f: String = k.get_value("UserFolder").unwrap_or_default();
                let f = f.trim_end_matches('\\').to_ascii_lowercase();
                if f.len() > 3 && !out.contains(&f) {
                    out.push(f);
                }
            }
        }
    }
    out
}

/// A file OneDrive may make online-only: on this disk, untouched for six months, not a link.
fn old_local_file(t: &Tree, i: u32, cutoff: i64) -> bool {
    let f = t.flags(i);
    f & (F_DIR | F_REPARSE | F_GONE | F_CLOUD) == 0 && t.alloc(i) > 0 && t.mtime(i) > 0 && t.mtime(i) < cutoff
}

/// Folders directly inside OneDrive that keep at least 100 MB of files nobody changed in six
/// months on this disk. Making them online-only frees the space; they stay in OneDrive.
pub fn onedrive_candidates(t: &Tree, now: i64) -> Vec<Suggestion> {
    onedrive_candidates_with(t, now, &onedrive_roots())
}

fn onedrive_candidates_with(t: &Tree, now: i64, roots: &[String]) -> Vec<Suggestion> {
    let cutoff = now - STALE_DAYS * DAY;
    let mut out = Vec::new();
    for r in roots {
        let Some(root) = t.find_path(r) else { continue };
        let mut any_cloud = false;
        t.walk(root, |i| any_cloud |= t.flags(i) & F_CLOUD != 0);
        for c in t.children(root) {
            if t.flags(c) & (F_DIR | F_REPARSE | F_GONE) != F_DIR {
                continue;
            }
            let (mut bytes, mut files) = (0u64, 0u32);
            t.walk(c, |i| {
                if old_local_file(t, i, cutoff) {
                    bytes += t.alloc(i);
                    files += 1;
                }
            });
            if bytes < ONLINE_MIN {
                continue;
            }
            out.push(Suggestion {
                kind: "online",
                id: c,
                name: t.name(c),
                path: t.path(c),
                bytes,
                size: t.alloc(c),
                files,
                compress_files: 0,
                touched: t.mtime(c),
                note: if any_cloud {
                    format!("{} files here haven't changed in six months. Newer files and files you set to “Always keep on this device” stay.", files)
                } else {
                    "Every file in this OneDrive is on this disk, so Files On-Demand may be off. Turn it on in OneDrive's settings, or this does nothing.".into()
                },
            });
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out
}

/// Checks that `id` still names that folder, directly inside a OneDrive folder, and returns the
/// files to make online-only.
pub fn online_files(t: &Tree, id: u32, path: &str, now: i64) -> Result<Vec<String>, &'static str> {
    if id == 0 || id as usize >= t.len() || t.is_gone(id) || t.flags(id) & (F_DIR | F_REPARSE) != F_DIR {
        return Err("No longer in the scan");
    }
    if !t.path(id).eq_ignore_ascii_case(path) {
        return Err("The scan changed since you chose this; review again");
    }
    let parent = t.path(t.parent(id)).trim_end_matches('\\').to_ascii_lowercase();
    if !onedrive_roots().contains(&parent) {
        return Err("Not directly inside a OneDrive folder");
    }
    let cutoff = now - STALE_DAYS * DAY;
    let mut files = Vec::new();
    t.walk(id, |i| {
        if old_local_file(t, i, cutoff) {
            files.push(t.path(i));
        }
    });
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;
    use crate::win;

    #[test]
    fn expands_env() {
        std::env::set_var("VT_TEST_X", "C:\\x");
        assert_eq!(expand("%VT_TEST_X%\\y").unwrap(), "C:\\x\\y");
        assert!(expand("%VT_NOPE_123%\\y").is_none());
    }

    #[test]
    fn guard_blocks_roots() {
        assert!(guard("C:\\").is_err());
        assert!(guard(&expand("%USERPROFILE%").unwrap()).is_err());
        assert!(guard(&expand("%LOCALAPPDATA%\\npm-cache").unwrap()).is_ok());
    }

    #[test]
    fn parses_pnputil() {
        let txt = "Microsoft PnP Utility\r\n\r\nPublished Name:     oem41.inf\r\nOriginal Name:      nvdmui.inf\r\nProvider Name:      NVIDIA\r\nClass Name:         Display adapters\r\nClass GUID:         {4d36e968}\r\nDriver Version:     05/14/2025 32.0.15.7652\r\nSigner Name:        Microsoft\r\n\r\nPublished Name:     oem7.inf\r\nOriginal Name:      nvdmui.inf\r\nProvider Name:      NVIDIA\r\nClass Name:         Display adapters\r\nDriver Version:     01/02/2025 32.0.15.6614\r\n";
        let v = parse_pnputil(txt);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].published, "oem41.inf");
        assert_eq!(v[1].version, "32.0.15.6614");
        assert!(version_key(&v[0].version) > version_key(&v[1].version));
    }

    #[test]
    fn environments_are_only_picked_when_their_packages_are_listed() {
        let v = |n: &[&str]| venv_rebuild(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(v(&["main.py", "Requirements.txt"]), ("pip install -r requirements.txt", "", true));
        assert_eq!(v(&["pyproject.toml", "uv.lock"]), ("uv sync", "", true));
        assert!(!v(&["pyproject.toml"]).2);
        let (cmd, warning, pick) = v(&["main.py"]);
        assert!(cmd.is_empty() && !warning.is_empty() && !pick);
    }

    #[test]
    fn finds_project_artifacts() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let p = r.push(0, &w("app"), F_DIR, 0, 0, 0);
        r.push(p, &w("package.json"), 0, 10, 4096, 500);
        r.push(p, &w("pnpm-lock.yaml"), 0, 10, 4096, 400);
        let nm = r.push(p, &w("node_modules"), F_DIR, 0, 0, 0);
        let inner = r.push(nm, &w("dep"), F_DIR, 0, 0, 0);
        r.push(inner, &w("package.json"), 0, 1, 4096, 900);
        r.push(inner, &w("node_modules"), F_DIR, 0, 0, 0);
        r.push(nm, &w("big.js"), 0, 1, 1_000_000, 900);
        let notproj = r.push(0, &w("node_modules"), F_DIR, 0, 0, 0); // no package.json beside it
        r.push(notproj, &w("x"), 0, 1, 4096, 0);
        let global = r.push(notproj, &w("some-cli"), F_DIR, 0, 0, 0); // a globally installed tool
        r.push(global, &w("package.json"), 0, 1, 4096, 0);
        r.push(global, &w("node_modules"), F_DIR, 0, 0, 0);
        let ext = r.push(0, &w("Program Files"), F_DIR, 0, 0, 0);
        r.push(ext, &w("package.json"), 0, 1, 4096, 0);
        r.push(ext, &w("node_modules"), F_DIR, 0, 0, 0);
        let proj2 = r.push(0, &w("tool"), F_DIR, 0, 0, 0);
        r.push(proj2, &w("Cargo.toml"), 0, 1, 4096, 0);
        r.push(proj2, &w("target"), F_DIR | F_REPARSE, 0, 0, 0); // a junction: never offered
        let t = Tree::from_raw(r, ScanMeta::default());
        let a = project_artifacts(&t);
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].project, "app");
        assert_eq!(a[0].rebuild, "pnpm install");
        assert_eq!(a[0].touched, 500, "node_modules' own mtime ignored");

        let id = a[0].id;
        assert!(confirm_artifact(&t, id, &a[0].path).is_ok());
        assert!(confirm_artifact(&t, id, "C:\\elsewhere\\node_modules").is_err(), "path must still match");
        let inner_nm = t.children(id).flat_map(|d| t.children(d)).find(|&g| t.name(g) == "node_modules").unwrap();
        assert!(confirm_artifact(&t, inner_nm, &t.path(inner_nm)).is_err(), "nested build folder refused");
        let notproj = t.children(0).find(|&c| t.name(c) == "node_modules").unwrap();
        assert!(confirm_artifact(&t, notproj, &t.path(notproj)).is_err(), "no marker file");
        let link = t.children(0).flat_map(|d| t.children(d)).find(|&g| t.name(g) == "target").unwrap();
        assert!(confirm_artifact(&t, link, &t.path(link)).is_err(), "links refused");
    }

    #[test]
    fn build_folders_are_checked_on_disk() {
        let base = std::env::temp_dir().join(format!("vt-art-{}", std::process::id()));
        // %TEMP% is inside AppData, which counts as installed software.
        let base = if crate::protect::is_installed_software(&base.to_string_lossy()) { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target").join(format!("vt-art-{}", std::process::id())) } else { base };
        let _ = std::fs::remove_dir_all(&base);
        let nm = base.join("app").join("node_modules");
        std::fs::create_dir_all(&nm).unwrap();
        let s = nm.to_string_lossy().into_owned();
        let before = confirm_artifact_on_disk(&s);
        std::fs::write(base.join("app").join("package.json"), b"{}").unwrap();
        let after = confirm_artifact_on_disk(&s);
        std::fs::remove_dir_all(&base).unwrap();
        assert!(before.is_err(), "no marker beside it");
        assert_eq!(after, Ok(()));
        assert!(confirm_artifact_on_disk(&s).is_err(), "gone");
    }

    #[test]
    fn rules_leave_user_data_alone() {
        let paths = |id: &str| DEFS.iter().find(|d| d.id == id).unwrap_or_else(|| panic!("{id}")).paths;
        assert!(DEFS.iter().all(|d| d.id != "vs-packages"), "holds Visual Studio's install records");
        assert!(DEFS.iter().flat_map(|d| d.paths).all(|p| !p.to_lowercase().contains("gpt4all")), "chats are kept beside the models");
        assert!(!paths("deno").contains(&"%LOCALAPPDATA%\\deno"), "localStorage and KV data are in there");
        assert!(!paths("pub-poetry-ccache").contains(&"%LOCALAPPDATA%\\pypoetry\\Cache"), "virtualenvs are in there");
        // A variable the user sets can name any folder, so a rule never empties all of it.
        for d in DEFS.iter().filter(|d| d.id != "temp-user") {
            for p in d.paths {
                assert!(!(p.starts_with('%') && p.ends_with('%')), "{} empties {p} whole", d.id);
            }
        }
        // No folder rule can be aimed at a place the guard refuses.
        for d in DEFS.iter().filter(|d| matches!(d.action, Action::Contents { .. } | Action::AdminContents { .. })) {
            for p in d.paths.iter().filter(|p| !p.contains('*')).filter_map(|p| expand(p)) {
                assert!(guard(&p).is_ok(), "{}: {p}", d.id);
            }
        }
    }

    #[test]
    fn resolve_matches_part_of_a_name() {
        let base = std::env::temp_dir().join(format!("vt-prefix-{}", std::process::id()));
        for d in ["models--a--b", "Models--c", "datasets--x", "my-own-work", "Cursor-Updater", "updater", "app-updater-old"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::env::set_var("VT_TEST_PREFIX", &base);
        let mut got: Vec<String> = resolve("%VT_TEST_PREFIX%\\models--*").iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        got.sort();
        let ends: Vec<PathBuf> = resolve("%VT_TEST_PREFIX%\\*-updater");
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(got, ["Models--c", "models--a--b"]);
        assert_eq!(ends, [base.join("Cursor-Updater")]);
        for d in DEFS {
            for p in d.paths {
                assert!(p.split('\\').all(|seg| seg.matches('*').count() <= 1), "{}: a segment can hold one wildcard: {p}", d.id);
            }
        }
    }

    #[test]
    fn compression_picks_old_text_heavy_folders() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let (now, old, new) = (1_800_000_000i64, 1_700_000_000i64, 1_799_999_000i64);
        let mut r = RawTree::default();
        r.push(NONE, &w("D:\\"), F_DIR, 0, 0, 0);
        let data = r.push(0, &w("Data"), F_DIR, 0, 0, 0);
        let logs = r.push(data, &w("old-logs"), F_DIR, 0, 0, 0);
        r.push(logs, &w("a.log"), 0, 0, 700 * MIB, old);
        r.push(logs, &w("b.zip"), 0, 0, 100 * MIB, old);
        let busy = r.push(data, &w("busy-logs"), F_DIR, 0, 0, 0);
        r.push(busy, &w("a.log"), 0, 0, 700 * MIB, new); // changed recently
        let photos = r.push(data, &w("photos"), F_DIR, 0, 0, 0);
        r.push(photos, &w("a.jpg"), 0, 0, 900 * MIB, old); // already compressed format
        let done = r.push(data, &w("packed"), F_DIR | F_COMPRESSED, 0, 0, 0);
        r.push(done, &w("a.log"), 0, 0, 700 * MIB, old);
        let od = r.push(0, &w("OneDrive"), F_DIR, 0, 0, 0);
        r.push(od, &w("a.log"), 0, 0, 700 * MIB, old);
        let t = Tree::from_raw(r, ScanMeta::default());
        let c = compress_candidates_with(&t, now, &[], &["d:\\onedrive".into()], 0);
        let names: Vec<&str> = c.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["old-logs"], "{c:?}");
        assert_eq!(c[0].bytes, 700 * MIB - 420 * MIB);
        assert_eq!(c[0].compress_files, 1);
        // Uncompressing has the same refusals, except being compressed already.
        let packed = t.children(t.children(0).next().unwrap()).find(|&c| t.name(c) == "packed").unwrap();
        let od = t.children(0).find(|&c| t.name(c) == "OneDrive").unwrap();
        assert_eq!(compress_refusal(&t, packed, &[], &[]), Some("Already compressed"));
        assert_eq!(place_refusal(&t, packed, &[], &["d:\\onedrive".into()]), None);
        assert!(confirm_uncompress(&t, packed, &t.path(packed)).is_ok());
        assert_eq!(place_refusal(&t, od, &[], &["d:\\onedrive".into()]), Some("Windows, program or OneDrive folder"));
        assert_eq!(c[0].size, 800 * MIB);
    }

    #[test]
    fn onedrive_lists_old_local_files_per_folder() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let (now, old, new) = (1_800_000_000i64, 1_700_000_000i64, 1_799_999_000i64);
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let od = r.push(0, &w("OneDrive"), F_DIR, 0, 0, 0);
        let pics = r.push(od, &w("Pictures"), F_DIR, 0, 0, 0);
        r.push(pics, &w("old.jpg"), 0, 0, 150 * MIB, old);
        r.push(pics, &w("new.jpg"), 0, 0, 150 * MIB, new);
        r.push(pics, &w("cloud.jpg"), F_CLOUD, 0, 0, old);
        let docs = r.push(od, &w("Docs"), F_DIR, 0, 0, 0);
        r.push(docs, &w("small.pdf"), 0, 0, 5 * MIB, old);
        let t = Tree::from_raw(r, ScanMeta::default());
        let c = onedrive_candidates_with(&t, now, &["c:\\onedrive".into()]);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!((c[0].name.as_str(), c[0].bytes, c[0].files), ("Pictures", 150 * MIB, 1));
        assert!(c[0].note.contains("six months"), "{}", c[0].note);
    }

    #[test]
    fn disk_steps_quote_names() {
        let d = |label: &str, distro: &str| VirtualDisk { label: label.into(), distro: distro.into(), path: String::new(), bytes: 1 };
        let s = disk_steps(&[d("WSL: Ubuntu", "Ubuntu"), d("WSL", "My Distro"), d("Docker Desktop", "")]);
        let at = |t: &str| s.iter().position(|x| x.starts_with(t)).unwrap_or_else(|| panic!("{t} not in {s:?}"));
        assert!(at("wsl -d Ubuntu -u root fstrim") < at("wsl --shutdown"), "trim needs the distribution running");
        assert!(at("wsl -d \"My Distro\" -u root fstrim") < at("wsl --shutdown"));
        assert!(at("docker builder prune") < at("wsl --shutdown"));
        assert!(at("wsl --shutdown") < at("diskpart") && at("diskpart") < at("select vdisk"));
        assert!(!s.iter().any(|x| x.contains("set-sparse") || x.contains("system prune")), "nothing that can lose data");
    }

    #[test]
    fn guard_refuses_odd_paths() {
        assert!(guard("relative\\cache").is_err());
        assert!(guard("C:\\Users\\x\\..\\..\\Windows").is_err());
        assert!(guard("\\\\.\\C:\\cache").is_err());
        assert!(guard(&format!("{}\\System32", win::windows_dir())).is_err());
        assert!(guard(&format!("{}\\Temp", win::windows_dir())).is_ok());
    }

    #[test]
    fn system_folders_ignore_the_environment() {
        std::env::set_var("ProgramData", "C:\\Users\\Public\\fake");
        assert_ne!(expand("%ProgramData%").unwrap(), "C:\\Users\\Public\\fake");
        let real = expand("%LOCALAPPDATA%").unwrap();
        std::env::set_var("LOCALAPPDATA", "C:\\Program Files\\fake");
        assert_eq!(expand("%LOCALAPPDATA%\\npm-cache").unwrap(), format!("{real}\\npm-cache"));
        std::env::set_var("LOCALAPPDATA", &real);
        assert_eq!(expand("%SystemRoot%\\Temp").unwrap(), format!("{}\\Temp", win::windows_dir()));
    }

    #[test]
    fn compressible_files_are_big_and_not_packed() {
        assert!(!compressible_file("a.log", 8192, 4096), "two clusters or less");
        assert!(compressible_file("a.log", 8193, 4096));
        assert!(!compressible_file("a.log", 8 * 1024, 0), "8 KiB floor when the cluster is unknown");
        assert!(compressible_file("a.log", 12 * 1024, 0));
        assert!(!compressible_file("a.log", 64 * 1024, 65536), "big clusters raise the floor");
        for n in ["x.jpg", "x.PNG", "x.mp4", "x.zip", "x.7z", "x.docx", "x.pdf", "x.woff2", "x.msi", "x.whl"] {
            assert!(!compressible_file(n, 1 << 20, 4096), "{n} is already compressed");
        }
        for n in ["x.exe", "x.dll", "x.txt", "README", ".gitignore", "x.tar"] {
            assert!(compressible_file(n, 1 << 20, 4096), "{n} can shrink");
        }
        assert_eq!(compress_saving(100 * 4096, 4096), 40 * 4096);
        assert_eq!(compress_saving(3 * 4096, 4096), 4096, "1.8 clusters round up to 2");
        assert_eq!(compress_saving(3 * 4096, 0), 4096, "4 KiB clusters when unknown");
    }

    #[test]
    fn tiny_files_are_not_worth_compressing() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let (now, old) = (1_800_000_000i64, 1_700_000_000i64);
        let mut r = RawTree::default();
        r.push(NONE, &w("D:\\"), F_DIR, 0, 0, 0);
        let data = r.push(0, &w("Data"), F_DIR, 0, 0, 0);
        let many = r.push(data, &w("many-small"), F_DIR, 0, 0, 0);
        // 100,000 files of 12 KiB: 1.1 GiB, but each saves at most a cluster.
        for k in 0..100_000 {
            r.push(many, &w(&format!("{k}.log")), 0, 0, 12 * 1024, old);
        }
        let t = Tree::from_raw(r, ScanMeta::default());
        let c = compress_candidates_with(&t, now, &[], &[], 4096);
        assert!(c.is_empty(), "{c:?}");
    }

    #[test]
    fn locations_dedup_case_and_nesting() {
        let v = dedup_nested(vec!["C:\\A\\hub".into(), "c:\\a".into(), "C:\\A\\".into(), "C:\\AB".into(), "C:\\a\\x\\y".into()]);
        assert_eq!(v, ["c:\\a", "C:\\AB"]);
    }

    #[test]
    fn driver_dates_sort_by_time() {
        assert_eq!(date_key("05/14/2025"), Some((2025, 5, 14)));
        assert_eq!(date_key("2025-05-14"), Some((2025, 5, 14)));
        assert_eq!(date_key("14/05/2025"), Some((2025, 5, 14)));
        assert!(date_key("12/31/2024") < date_key("01/02/2025"), "not compared as text");
        assert_eq!(date_key("soon"), None);
    }

    /// A temp folder standing in for a rule's location. Removed afterwards.
    #[test]
    fn resolve_never_follows_links_at_any_segment() {
        let base = std::env::temp_dir().join(format!("vt-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let outside = base.join("outside");
        std::fs::create_dir_all(outside.join("Cache")).unwrap();
        std::fs::create_dir_all(base.join("root").join("real").join("Cache")).unwrap();
        std::fs::create_dir_all(base.join("root").join("Content.Outlook").join("Cache")).unwrap();
        let mk = |link: std::path::PathBuf, to: &std::path::Path| std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(to).output().map(|o| o.status.success()).unwrap_or(false);
        let made = mk(base.join("root").join("linked"), &outside) && mk(base.join("root").join("mid"), &outside);
        std::env::set_var("VT_TEST_RESOLVE", base.join("root"));
        let wild = resolve("%VT_TEST_RESOLVE%\\*\\Cache");
        let middle = resolve("%VT_TEST_RESOLVE%\\mid\\Cache");
        let _ = std::fs::remove_dir(base.join("root").join("linked"));
        let _ = std::fs::remove_dir(base.join("root").join("mid"));
        let _ = std::fs::remove_dir_all(&base);
        assert!(made, "the junctions couldn't be made");
        let names: Vec<String> = wild.iter().map(|p| p.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["real"], "a junction at the wildcard and Content.Outlook are skipped");
        assert!(middle.is_empty(), "a junction in the middle isn't followed");
    }

    #[test]
    fn finds_bound_drivers() {
        let txt = "Microsoft PnP Utility\r\n\r\nInstance ID:                SWD\\PRINTENUM\\X\r\nStatus:                     Disconnected\r\nDriver Name:                oem169.inf\r\nMatching Drivers:\r\n    Driver Name:            oem12.inf\r\n";
        let b = bound_drivers(txt);
        assert!(b.contains("oem169.inf"));
        assert!(!b.contains("oem12.inf"), "matching drivers are not bound");
    }
}
