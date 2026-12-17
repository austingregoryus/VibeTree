//! Explorer, terminal and Recycle Bin integration.

use std::os::windows::process::CommandExt;
use std::process::Command;

use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};

const CREATE_NEW_CONSOLE: u32 = 0x10;

pub fn reveal(path: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    #[link(name = "shell32")]
    extern "system" {
        fn ILCreateFromPathW(psz_path: *const u16) -> *mut core::ffi::c_void;
        fn ILFree(pidl: *mut core::ffi::c_void);
        fn SHOpenFolderAndSelectItems(pidl_folder: *const core::ffi::c_void, cidl: u32, apidl: *const *const core::ffi::c_void, dw_flags: u32) -> i32;
    }

    let clean = path.strip_prefix("\\\\?\\").unwrap_or(path).trim();
    anyhow::ensure!(!clean.is_empty() && !clean.chars().any(|c| c.is_control()), "invalid path");
    let p = if clean.len() == 2 && clean.as_bytes()[1] == b':' {
        format!("{clean}\\")
    } else if clean.len() == 3 && clean.as_bytes()[1] == b':' && clean.ends_with('\\') {
        clean.to_string()
    } else {
        clean.trim_end_matches('\\').to_string()
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    // S_OK (0) or S_FALSE (1) means we initialized COM on this thread and must uninitialize it.
    let _com = ComGuard(hr == 0 || hr == 1);

    let wide: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
    let pidl = unsafe { ILCreateFromPathW(wide.as_ptr()) };
    if !pidl.is_null() {
        let rc = unsafe { SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0) };
        unsafe { ILFree(pidl) };
        if rc >= 0 {
            return Ok(());
        }
    }
    // Fallback for drive roots or virtual paths where ILCreateFromPathW returns null.
    anyhow::ensure!(!p.contains('"'), "invalid path");
    Command::new("explorer.exe").arg(&p).spawn()?;
    Ok(())
}

pub fn open_terminal(dir: &str) -> anyhow::Result<()> {
    if Command::new("wt.exe").arg("-d").arg(dir).spawn().is_ok() {
        return Ok(());
    }
    Command::new("cmd.exe").arg("/K").current_dir(dir).creation_flags(CREATE_NEW_CONSOLE).spawn()?;
    Ok(())
}

pub fn open_recycle_bin() -> anyhow::Result<()> {
    Command::new("explorer.exe").arg("shell:RecycleBinFolder").spawn()?;
    Ok(())
}

/// Opens a program through the shell, so one that asks for administrator rights
/// (System Protection, for one) gets Windows' prompt instead of failing to start.
pub fn open_program(exe: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(exe));
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    // Values above 32 mean success; 5 is "access denied", which is what declining the prompt gives.
    anyhow::ensure!(r as isize > 32, "Windows couldn't open it (code {})", r as isize);
    Ok(())
}

/// Sends paths to the Recycle Bin in one shell operation. Items too large for the
/// bin trigger Windows' own "delete permanently?" prompt rather than vanishing silently.
pub fn recycle(paths: &[String]) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING) as u16;
    let r = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted != 0 {
        anyhow::bail!("Cancelled");
    }
    if r != 0 {
        // Partial failures still return non-zero; the caller checks each path afterwards.
        if paths.iter().all(|p| std::fs::symlink_metadata(p).is_ok()) {
            anyhow::bail!("Windows couldn't move these to the Recycle Bin (error {r:#x}). They may be in use.");
        }
    }
    Ok(())
}
