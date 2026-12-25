//! Small Win32 helpers shared by the scanners.

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetLogicalDrives, GetVolumeInformationW, GetDriveTypeW};

pub fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Turns a user path into a `\\?\` path so long paths and odd names work.
/// No trailing NUL.
pub fn long_path(path: &str) -> Vec<u16> {
    let p = path.replace('/', "\\");
    let s = if p.starts_with("\\\\?\\") || p.starts_with("\\\\.\\") {
        p
    } else if let Some(unc) = p.strip_prefix("\\\\") {
        format!("\\\\?\\UNC\\{unc}")
    } else {
        format!("\\\\?\\{p}")
    };
    s.encode_utf16().collect()
}

/// Closes the handle on drop.
pub struct Handle(pub HANDLE);

impl Handle {
    pub fn valid(h: HANDLE) -> Option<Handle> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Handle(h))
        }
    }
}

// Kernel handles are process-wide and usable from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

/// (total bytes, free bytes) for the volume holding `path`, both as this user sees them:
/// with disk quotas, the total is their quota and the free space what is left of it.
pub fn disk_space(path: &str) -> Option<(u64, u64)> {
    let w = wide_nul(path);
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some((total, avail.min(total)))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Volume {
    /// `C:\`
    pub root: String,
    pub label: String,
    /// NTFS, ReFS, exFAT, FAT32, …
    pub fs: String,
    /// fixed, removable, network, cdrom, ram, unknown
    pub kind: String,
    pub total: u64,
    pub free: u64,
}

/// False where Windows deletes for good instead of using the Recycle Bin: network shares, by
/// address or by drive letter, and removable drives. Anything not known to be a fixed drive
/// counts as having none, so the person is warned rather than surprised.
pub fn has_recycle_bin(path: &str) -> bool {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let b = path.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return false;
    }
    unsafe { GetDriveTypeW(wide_nul(&format!("{}:\\", b[0] as char)).as_ptr()) == 3 }
}

pub fn volumes() -> Vec<Volume> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = wide_nul(&root);
        let kind = match unsafe { GetDriveTypeW(w.as_ptr()) } {
            2 => "removable",
            3 => "fixed",
            4 => "network",
            5 => "cdrom",
            6 => "ram",
            _ => "unknown",
        };
        if kind == "cdrom" || kind == "unknown" {
            continue;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok == 0 {
            continue; // empty card reader, disconnected share
        }
        let z = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        let (total, free) = disk_space(&root).unwrap_or((0, 0));
        out.push(Volume { root, label: z(&label), fs: z(&fs), kind: kind.into(), total, free });
    }
    out
}

/// True when this process runs with an elevated (administrator) token.
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let _g = Handle(tok);
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, &mut e as *mut _ as *mut _, std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// The Windows folder, from the system rather than `%SystemRoot%`, which a user can override.
pub fn windows_dir() -> String {
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut b = [0u16; 261];
    let n = unsafe { GetSystemWindowsDirectoryW(b.as_mut_ptr(), b.len() as u32) } as usize;
    if n == 0 || n > b.len() {
        return "C:\\Windows".into();
    }
    String::from_utf16_lossy(&b[..n])
}

/// `C:\Windows\System32`, from the system.
pub fn system_dir() -> String {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut b = [0u16; 261];
    let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), b.len() as u32) } as usize;
    if n == 0 || n > b.len() {
        return format!("{}\\System32", windows_dir());
    }
    String::from_utf16_lossy(&b[..n])
}

/// A known folder (ProgramData, Program Files) from the system's registration,
/// not from environment variables.
pub fn known_folder(id: &windows_sys::core::GUID) -> Option<String> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p) };
    if hr != 0 || p.is_null() {
        if !p.is_null() {
            unsafe { CoTaskMemFree(p.cast()) };
        }
        return None;
    }
    let len = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) });
    unsafe { CoTaskMemFree(p.cast()) };
    Some(s)
}

/// Where `h` really is, with every junction and link resolved, as `C:\…` or `\\server\…`.
pub fn final_path(h: &Handle) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut b = vec![0u16; 1024];
    loop {
        let n = unsafe { GetFinalPathNameByHandleW(h.0, b.as_mut_ptr(), b.len() as u32, 0) } as usize;
        if n == 0 {
            return None;
        }
        if n < b.len() {
            return Some(plain_path(&String::from_utf16_lossy(&b[..n])));
        }
        b.resize(n + 1, 0);
    }
}

/// Strips `\\?\` and `\\?\UNC\` so paths compare in their everyday form.
pub fn plain_path(p: &str) -> String {
    if let Some(r) = p.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{r}")
    } else {
        p.strip_prefix("\\\\?\\").unwrap_or(p).to_string()
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Reads a NUL-terminated UTF-16 string.
///
/// # Safety
/// `p` must point to a NUL-terminated UTF-16 string.
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_fixed_drives_have_a_recycle_bin() {
        assert!(super::has_recycle_bin(&super::windows_dir()));
        for p in [r"\\server\share\a.zip", r"\\?\UNC\server\share\a", "relative", "", "1:\\x"] {
            assert!(!super::has_recycle_bin(p), "{p}");
        }
    }
}
