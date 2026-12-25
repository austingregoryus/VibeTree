//! File categories, age buckets and breakdowns used by the map colours and the side panels.

use std::collections::HashMap;

use serde::Serialize;

use crate::model::{Tree, F_CLOUD, F_DIR, F_GONE, F_LINK_ALIAS, F_REPARSE};

/// Colour category for a file, from its extension. Order matters: the UI indexes a palette by it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize)]
#[repr(u8)]
pub enum Cat {
    Video = 0,
    Image = 1,
    Audio = 2,
    Doc = 3,
    Archive = 4,
    Code = 5,
    System = 6,
    Model = 7,
    Other = 8,
}

pub const CAT_NAMES: [&str; 9] = ["Video", "Images", "Audio", "Documents", "Archives & disk images", "Code & data", "Programs & system", "AI models", "Other"];

/// Longest extension kept, in UTF-16 units. Longer "extensions" are usually not ones.
const EXT_MAX: usize = 11;

/// A file extension, ASCII-lowercased, stored inline so classifying a file never
/// allocates. Holds up to [`EXT_MAX`] UTF-16 units, which is at most 33 UTF-8 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExtKey {
    len: u8,
    buf: [u8; EXT_MAX * 3],
}

impl ExtKey {
    pub fn as_str(&self) -> &str {
        // Only ever filled by `char::encode_utf8`, so always valid.
        std::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }
}

impl std::fmt::Debug for ExtKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_str().fmt(f)
    }
}

pub fn ext_of(name: &[u16]) -> Option<ExtKey> {
    let dot = name.iter().rposition(|&c| c == b'.' as u16)?;
    if dot == 0 || dot + 1 == name.len() || name.len() - dot > EXT_MAX + 1 {
        return None;
    }
    let mut k = ExtKey { len: 0, buf: [0; EXT_MAX * 3] };
    let mut n = 0;
    for ch in char::decode_utf16(name[dot + 1..].iter().copied()) {
        let ch = ch.unwrap_or(char::REPLACEMENT_CHARACTER).to_ascii_lowercase();
        // One UTF-16 unit is at most 3 UTF-8 bytes (a surrogate pair is 2 units, 4 bytes).
        n += ch.encode_utf8(&mut k.buf[n..]).len();
    }
    k.len = n as u8;
    Some(k)
}

pub fn category(ext: Option<&str>) -> Cat {
    let Some(e) = ext else { return Cat::Other };
    match e {
        "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "flv" | "ts" | "mts" | "m2ts" | "vob" | "mpg" | "mpeg" => Cat::Video,
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "heic" | "heif" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "psd" | "svg" | "ico" | "avif" => Cat::Image,
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "aif" => Cat::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "rtf" | "odt" | "ods" | "csv" | "epub" | "one" | "pst" | "ost" | "msg" | "eml" => Cat::Doc,
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "vdi" | "qcow2" | "cab" | "msi" | "msp" | "wim" | "esd" | "appx" | "msix" => Cat::Archive,
        "rs" | "js" | "mjs" | "cjs" | "tsx" | "jsx" | "py" | "pyc" | "c" | "cc" | "cpp" | "h" | "hpp" | "cs" | "java" | "class" | "jar" | "go" | "rb" | "php" | "json" | "yaml" | "yml" | "toml" | "lock" | "html" | "htm" | "css" | "scss" | "svelte" | "vue" | "sql" | "sh" | "ps1" | "ipynb" | "map" | "xml" | "rlib" | "rmeta" | "d" | "o" | "a" | "whl" | "parquet" => Cat::Code,
        "gguf" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx" | "h5" | "tflite" | "pb" => Cat::Model,
        "exe" | "dll" | "sys" | "bin" | "dat" | "db" | "sqlite" | "pak" | "so" | "lib" | "obj" | "pdb" | "node" | "mui" | "cat" | "etl" | "evtx" | "log" | "tmp" | "blob" | "ldb" | "idx" | "vdf" | "ucas" | "utoc" | "assets" | "bundle" | "res" | "pck" | "big" | "wad" | "dmp" | "edb" | "jrs" | "chk" => Cat::System,
        _ => Cat::Other,
    }
}

pub fn category_of(t: &Tree, i: u32) -> Cat {
    category(ext_of(t.name_wide(i)).as_ref().map(ExtKey::as_str))
}

/// Age bucket from last write time: 0 = this week … 5 = over two years, 255 = unknown.
pub fn age_bucket(mtime: i64, now: i64) -> u8 {
    if mtime <= 0 {
        return 255;
    }
    let days = (now - mtime) / 86_400;
    match days {
        ..=7 => 0,
        8..=30 => 1,
        31..=90 => 2,
        91..=365 => 3,
        366..=730 => 4,
        _ => 5,
    }
}

pub const AGE_NAMES: [&str; 6] = ["This week", "This month", "Last 3 months", "This year", "1–2 years", "Over 2 years"];

fn cat_number<S: serde::Serializer>(c: &Cat, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u8(*c as u8)
}

#[derive(serde::Serialize, Clone)]
pub struct ExtStat {
    pub ext: String,
    /// As its number, like everywhere else the UI gets one.
    #[serde(serialize_with = "cat_number")]
    pub cat: Cat,
    pub bytes: u64,
    pub files: u64,
}

#[derive(serde::Serialize)]
pub struct Breakdown {
    /// Allocated bytes per category, indexed like [`CAT_NAMES`].
    pub cats: Vec<u64>,
    pub cat_names: Vec<&'static str>,
    /// Top extensions by allocated bytes.
    pub exts: Vec<ExtStat>,
    /// Allocated bytes per age bucket, indexed like [`AGE_NAMES`], plus a final "unknown".
    pub ages: Vec<u64>,
    pub age_names: Vec<&'static str>,
}

pub fn breakdown(t: &Tree, root: u32, now: i64, top_exts: usize) -> Breakdown {
    let mut cats = vec![0u64; CAT_NAMES.len()];
    let mut ages = vec![0u64; AGE_NAMES.len() + 1];
    // Keyed inline; strings are only built for the extensions that make the top list.
    let mut exts: HashMap<Option<ExtKey>, (u64, u64)> = HashMap::new();
    t.walk(root, |i| {
        if t.is_dir(i) {
            return;
        }
        let b = t.disk(i);
        let ext = ext_of(t.name_wide(i));
        let c = &mut cats[category(ext.as_ref().map(ExtKey::as_str)) as usize];
        *c = c.saturating_add(b);
        let a = age_bucket(t.mtime(i), now);
        let g = &mut ages[if a == 255 { AGE_NAMES.len() } else { a as usize }];
        *g = g.saturating_add(b);
        let e = exts.entry(ext).or_default();
        e.0 = e.0.saturating_add(b);
        e.1 += 1;
    });
    let mut exts: Vec<(Option<ExtKey>, (u64, u64))> = exts.into_iter().collect();
    exts.sort_unstable_by(|a, b| b.1 .0.cmp(&a.1 .0));
    exts.truncate(top_exts);
    let exts = exts
        .into_iter()
        .map(|(k, (bytes, files))| {
            let ext = k.as_ref().map(ExtKey::as_str);
            ExtStat { cat: category(ext), ext: ext.unwrap_or("(none)").to_string(), bytes, files }
        })
        .collect();
    Breakdown { cats, cat_names: CAT_NAMES.to_vec(), exts, ages, age_names: AGE_NAMES.to_vec() }
}

// ---- hidden-waste lenses (pure in-memory Tree queries) ----

#[derive(Serialize, Clone, Debug)]
pub struct StaleInstaller {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub mtime: i64,
    /// "installer" (.msi/.msix/setup .exe) or "archive" (.iso/.img/.zip/.7z/.rar)
    pub kind: &'static str,
    /// Name of a matching installed app when stopword-filtered tokens match.
    pub installed_app: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ArchivePair {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub mtime: i64,
    pub folder_name: String,
    pub folder_bytes: u64,
}

const INSTALLER_STOPWORDS: &[&str] = &[
    "setup", "install", "installer", "update", "updater", "download", "release", "stable",
    "latest", "win", "win32", "win64", "windows", "x64", "x86", "amd64", "arm64", "exe",
    "msi", "msix", "full", "offline", "web", "portable", "beta", "alpha", "rc", "final",
];

fn brand_tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| w.len() >= 3 && !w.chars().all(|c| c.is_ascii_digit()) && !INSTALLER_STOPWORDS.contains(&w.as_str()))
        .collect()
}

/// Old installers and archives sitting in Downloads or Desktop (resolved via Windows Known Folders).
pub fn stale_installers(t: &Tree, installed_names: &[String], now: i64, min_age_days: i64, min_bytes: u64) -> Vec<StaleInstaller> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Downloads};
    let cutoff = now - min_age_days * 86_400;
    let app_tokens: Vec<(&String, Vec<String>)> = installed_names
        .iter()
        .map(|n| (n, brand_tokens(n)))
        .filter(|(_, toks)| !toks.is_empty())
        .collect();

    let mut roots = Vec::new();
    for fid in [&FOLDERID_Downloads, &FOLDERID_Desktop] {
        if let Some(dir) = crate::win::known_folder(fid) {
            if let Some(id) = t.find_path(&dir).filter(|&i| !t.is_gone(i) && t.is_dir(i)) {
                roots.push(id);
            }
        }
    }

    let mut out = Vec::new();
    for root in roots {
        t.walk(root, |i| {
            let f = t.flags(i);
            if f & (F_DIR | F_GONE | F_CLOUD | F_LINK_ALIAS) != 0 {
                return;
            }
            let alloc = t.alloc(i);
            let mtime = t.mtime(i);
            if alloc < min_bytes || mtime == 0 || mtime >= cutoff {
                return;
            }
            let Some(ext) = ext_of(t.name_wide(i)) else { return };
            let kind = match ext.as_str() {
                "msi" | "msix" | "msixbundle" | "appx" => "installer",
                "exe" => {
                    let low = t.name(i).to_ascii_lowercase();
                    if low.contains("setup") || low.contains("install") || low.contains("update") || low.contains("x64") || low.contains("x86") || low.contains("win64") {
                        "installer"
                    } else {
                        return; // avoid flagging portable tools like rufus.exe / putty.exe
                    }
                }
                "iso" | "img" | "zip" | "7z" | "rar" => "archive",
                _ => return,
            };
            let name = t.name(i);
            let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s);
            let ftoks = brand_tokens(stem);
            let installed_app = if kind == "installer" && !ftoks.is_empty() {
                app_tokens.iter().find(|(_, atoks)| atoks.iter().any(|a| ftoks.contains(a))).map(|(n, _)| (*n).clone())
            } else {
                None
            };
            out.push(StaleInstaller { id: i, name, path: t.path(i), bytes: alloc, mtime, kind, installed_app });
        });
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out.truncate(200);
    out
}

fn archive_stem(name: &str) -> Option<&str> {
    let low = name.to_ascii_lowercase();
    for suffix in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".7z.001", ".part1.rar", ".zip", ".7z", ".rar", ".tgz"] {
        if low.ends_with(suffix) && name.len() > suffix.len() {
            return Some(&name[..name.len() - suffix.len()]);
        }
    }
    None
}

/// Files that are probably done with: old installers in Downloads and on the Desktop, and
/// archives unpacked beside themselves. An archive that is both is only in the second list.
pub fn waste(t: &Tree, installed_names: &[String], now: i64) -> (Vec<StaleInstaller>, Vec<ArchivePair>) {
    let archives = extracted_archives(t, 10 << 20);
    let mut installers = stale_installers(t, installed_names, now, 30, 5 << 20);
    installers.retain(|i| !archives.iter().any(|a| a.id == i.id));
    (installers, archives)
}

/// Likely extracted archives: `<name>.(zip|7z|rar|tar.gz|...)` sitting beside a `<name>/`
/// folder of comparable or larger size. Pruned O(1) per directory.
pub fn extracted_archives(t: &Tree, min_bytes: u64) -> Vec<ArchivePair> {
    let mut out = Vec::new();
    let mut stack = vec![0u32];
    while let Some(d) = stack.pop() {
        // A folder with one child still gets searched; only the pair check below needs two.
        if t.flags(d) & (F_GONE | F_REPARSE) != 0 || t.alloc(d) < min_bytes {
            continue;
        }
        let mut has_archive = false;
        let mut has_dir = false;
        for c in t.children(d) {
            let f = t.flags(c);
            if f & F_GONE != 0 {
                continue;
            }
            if f & F_DIR != 0 {
                if f & F_REPARSE == 0 {
                    let n = t.name(c).to_ascii_lowercase();
                    if !matches!(n.as_str(), "windows" | "program files" | "program files (x86)" | "programdata" | "appdata" | "node_modules" | ".git" | "target" | "$recycle.bin" | "system volume information") {
                        stack.push(c);
                        if t.alloc(c) >= min_bytes / 2 {
                            has_dir = true;
                        }
                    }
                }
            } else if f & (F_CLOUD | F_LINK_ALIAS) == 0 && t.alloc(c) >= min_bytes {
                if let Some(ext) = ext_of(t.name_wide(c)) {
                    if matches!(ext.as_str(), "zip" | "7z" | "rar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "001") {
                        has_archive = true;
                    }
                }
            }
        }
        if !(has_archive && has_dir) {
            continue;
        }
        let mut dirs: HashMap<String, (String, u64)> = HashMap::new();
        for c in t.children(d) {
            let f = t.flags(c);
            if f & (F_DIR | F_GONE | F_REPARSE) == F_DIR && t.alloc(c) >= min_bytes / 2 {
                let n = t.name(c);
                dirs.insert(n.to_ascii_lowercase(), (n, t.alloc(c)));
            }
        }
        for c in t.children(d) {
            let f = t.flags(c);
            if f & (F_DIR | F_GONE | F_CLOUD | F_LINK_ALIAS) != 0 || t.alloc(c) < min_bytes {
                continue;
            }
            let name = t.name(c);
            if let Some(stem) = archive_stem(&name) {
                if let Some((folder_name, folder_bytes)) = dirs.get(&stem.to_ascii_lowercase()) {
                    if *folder_bytes >= t.alloc(c) / 2 {
                        out.push(ArchivePair {
                            id: c,
                            name,
                            path: t.path(c),
                            bytes: t.alloc(c),
                            mtime: t.mtime(c),
                            folder_name: folder_name.clone(),
                            folder_bytes: *folder_bytes,
                        });
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out.truncate(200);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let cat = |s: &str| category(ext_of(&w(s)).as_ref().map(ExtKey::as_str));
        assert_eq!(cat("Movie.MKV"), Cat::Video);
        assert_eq!(cat("llama.gguf"), Cat::Model);
        assert_eq!(ext_of(&w(".gitignore")), None);
        assert_eq!(ext_of(&w("noext")), None);
        assert_eq!(ext_of(&w("a.ÜNÏ")).unwrap().as_str(), "ÜnÏ", "only ASCII is lowered");
        assert_eq!(ext_of(&w("x.ABCDEFGHIJK")).unwrap().as_str(), "abcdefghijk", "11 units fit");
        assert_eq!(ext_of(&w("x.ABCDEFGHIJKL")), None, "12 is too long");
        // 11 three-byte characters: the worst case for the inline buffer.
        let wide = format!("f.{}", "\u{4E2D}".repeat(11));
        assert_eq!(ext_of(&w(&wide)).unwrap().as_str(), "\u{4E2D}".repeat(11));
        // A lone surrogate becomes U+FFFD instead of breaking the key.
        assert_eq!(ext_of(&[b'f' as u16, b'.' as u16, 0xD800]).unwrap().as_str(), "\u{FFFD}");
        assert_eq!(age_bucket(0, 100), 255);
        let now = 1_790_000_000;
        assert_eq!(age_bucket(now - 86_400 * 400, now), 4);
        assert_eq!(age_bucket(now - 3600, now), 0);
    }

    #[test]
    fn archives_found_below_a_folder_with_one_child() {
        use crate::model::{RawTree, ScanMeta, NONE};
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mb = 1u64 << 20;
        let mut r = RawTree::default();
        r.push(NONE, &w("D:\\"), F_DIR, 0, 0, 0);
        let only = r.push(0, &w("Downloads"), F_DIR, 0, 0, 0); // its only child
        let inner = r.push(only, &w("stuff"), F_DIR, 0, 0, 0);
        r.push(inner, &w("game.zip"), 0, 0, 200 * mb, 1);
        let folder = r.push(inner, &w("game"), F_DIR, 0, 0, 0);
        r.push(folder, &w("data.bin"), 0, 0, 300 * mb, 1);
        let t = Tree::from_raw(r, ScanMeta::default());
        let found = extracted_archives(&t, 100 * mb);
        assert_eq!(found.len(), 1, "{}", found.len());
        assert_eq!(found[0].folder_name, "game");
    }

    #[test]
    fn an_old_unpacked_download_is_listed_once() {
        use crate::model::{RawTree, ScanMeta, NONE};
        use windows_sys::Win32::UI::Shell::FOLDERID_Downloads;
        let Some(dir) = crate::win::known_folder(&FOLDERID_Downloads) else { return };
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mb = 1u64 << 20;
        let mut r = RawTree::default();
        r.push(NONE, &w(&dir), F_DIR, 0, 0, 0);
        r.push(0, &w("game.zip"), 0, 0, 200 * mb, 1);
        r.push(0, &w("other.zip"), 0, 0, 50 * mb, 1);
        let folder = r.push(0, &w("game"), F_DIR, 0, 0, 0);
        r.push(folder, &w("data.bin"), 0, 0, 300 * mb, 1);
        let t = Tree::from_raw(r, ScanMeta { root_path: dir, ..Default::default() });
        let now = 100 * 86_400;
        assert_eq!(stale_installers(&t, &[], now, 30, 5 * mb).len(), 2);
        let (installers, archives) = waste(&t, &[], now);
        assert_eq!((installers.len(), archives.len()), (1, 1));
    }

    /// Counts heap allocations per thread, so tests running in parallel don't interfere.
    /// It is the global allocator for this crate's whole test binary; it only counts.
    struct Counting;
    thread_local!(static ALLOCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
    unsafe impl std::alloc::GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
            let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
            unsafe { std::alloc::System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
            unsafe { std::alloc::System.dealloc(p, l) }
        }
    }
    #[global_allocator]
    static COUNTING: Counting = Counting;

    #[test]
    fn ext_key_does_not_allocate() {
        let names: Vec<Vec<u16>> = ["Movie.MKV", "photo.jpeg", "noext", "a.ÜnÏ", "backup.tar.gz"].iter().map(|s| s.encode_utf16().collect()).collect();
        let mut got = [Cat::Other; 5];
        let before = ALLOCS.with(|c| c.get());
        for (g, n) in got.iter_mut().zip(&names) {
            *g = category(ext_of(n).as_ref().map(ExtKey::as_str));
        }
        assert_eq!(ALLOCS.with(|c| c.get()), before, "ext_of + category allocated");
        assert_eq!(got, [Cat::Video, Cat::Image, Cat::Other, Cat::Other, Cat::Archive]);
    }
}
