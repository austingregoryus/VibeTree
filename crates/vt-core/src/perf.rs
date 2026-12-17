//! Live process and system readings for the Performance view, plus what starts with Windows.
//!
//! Everything here only reads. Process numbers come from one `NtQuerySystemInformation` call,
//! the way Task Manager gets them, so protected and other users' processes are counted too
//! without opening them. Opening a process (for its exe path and display name) is the only
//! per-process call, and a process that refuses just keeps its image name.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows_sys::Win32::Foundation::{LocalFree, FILETIME, STATUS_INFO_LENGTH_MISMATCH};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, PowerGetActiveScheme, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, ENUM_SERVICE_STATUS_PROCESSW, SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_WIN32,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{GetActiveProcessorCount, GetSystemTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

use crate::win::{wide_nul, Handle};

/// One app in one sample: every process with the same exe, added up. Each Service Host
/// process is its own app, named after the services it runs.
#[derive(Debug, Clone, Serialize)]
pub struct AppSample {
    pub key: Arc<str>,
    pub name: Arc<str>,
    /// Image name of the processes, like `chrome.exe`.
    pub exe: Arc<str>,
    pub path: Option<Arc<str>>,
    pub procs: u32,
    /// Share of all processors, 0–100, as Task Manager shows it.
    pub cpu: f32,
    /// Private working set: the memory Task Manager's Memory column shows.
    pub mem: u64,
    /// Private bytes committed, including what's been paged out.
    pub commit: u64,
    /// Bytes read and written per second, to disk and network alike.
    pub io: f64,
    /// Hard page faults per second (memory read back from disk).
    pub faults: f32,
    /// Most handles held by any one of its processes.
    pub max_handles: u32,
    /// For a Service Host, the short names of the services it runs (`wuauserv`), which
    /// unlike display names aren't translated.
    pub services: Arc<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sample {
    /// Unix time in milliseconds.
    pub at: u64,
    /// Seconds since the previous sample.
    pub secs: f32,
    pub cpu: f32,
    pub cores: u32,
    pub mem_total: u64,
    pub mem_avail: u64,
    pub commit: u64,
    pub commit_limit: u64,
    /// Pages read from disk to satisfy page faults, per second.
    pub pages_in: Option<f32>,
    /// The busiest physical disk's busy time, 0–100, and its name ("C:" or "Disk 1").
    pub disk_busy: Option<f32>,
    pub disk: Option<String>,
    /// Processor speed as a percentage of its rated speed (over 100 when boosting).
    pub cpu_perf: Option<f32>,
    pub procs: u32,
    pub apps: Vec<AppSample>,
}

/// Takes a [`Sample`] each time [`Sampler::tick`] is called. The first call only sets the
/// baseline, since every rate needs two readings.
pub struct Sampler {
    buf: Vec<u64>,
    prev: Option<Prev>,
    pdh: Option<Pdh>,
    names: HashMap<(u32, i64), Arc<Ident>>,
    descriptions: HashMap<String, Option<String>>,
    services: HashMap<u32, Vec<Service>>,
    services_at: Option<Instant>,
    cores: u32,
}

struct Prev {
    at: Instant,
    idle: u64,
    total: u64,
    procs: HashMap<(u32, i64), (i64, u64, u32)>, // cpu time, io bytes, hard faults
}

struct Ident {
    key: Arc<str>,
    name: Arc<str>,
    exe: Arc<str>,
    path: Option<Arc<str>>,
    services: Arc<Vec<String>>,
}

struct Service {
    short: String,
    display: String,
}

struct Proc {
    pid: u32,
    create: i64,
    image: String,
    cpu: i64,
    ws_private: u64,
    commit: u64,
    io: u64,
    hard_faults: u32,
    handles: u32,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler {
            buf: vec![0; 64 * 1024],
            prev: None,
            pdh: Pdh::open(),
            names: HashMap::new(),
            descriptions: HashMap::new(),
            services: HashMap::new(),
            services_at: None,
            cores: unsafe { GetActiveProcessorCount(0xffff) }.max(1),
        }
    }

    pub fn tick(&mut self) -> Option<Sample> {
        let now = Instant::now();
        let procs = read_procs(&mut self.buf);
        let (idle, total) = system_times();
        let pdh = self.pdh.as_ref().map(Pdh::collect);
        if self.services_at.is_none_or(|t| now.duration_since(t).as_secs() >= 15) {
            self.services = services_by_pid();
            self.services_at = Some(now);
            // A Service Host can start or stop services, so name them again.
            self.names.retain(|_, id| !id.key.starts_with("svchost:"));
        }

        let seen: HashSet<(u32, i64)> = procs.iter().map(|p| (p.pid, p.create)).collect();
        self.names.retain(|k, _| seen.contains(k));
        let prev = self.prev.replace(Prev {
            at: now,
            idle,
            total,
            procs: procs.iter().map(|p| ((p.pid, p.create), (p.cpu, p.io, p.hard_faults))).collect(),
        })?;

        let secs = now.duration_since(prev.at).as_secs_f64().max(0.001);
        let wall = secs * 1e7 * self.cores as f64; // processor time available, in 100 ns units
        let busy = |dt: u64, di: u64| if dt == 0 { 0.0 } else { (dt.saturating_sub(di) as f64 / dt as f64 * 100.0) as f32 };
        let mut groups: HashMap<Arc<str>, AppSample> = HashMap::new();
        for p in &procs {
            if p.pid == 0 {
                continue; // the Idle process is the processors' spare time
            }
            let id = self.ident(p);
            let (cpu0, io0, f0) = prev.procs.get(&(p.pid, p.create)).copied().unwrap_or((p.cpu, p.io, p.hard_faults));
            let g = groups.entry(id.key.clone()).or_insert_with(|| AppSample {
                key: id.key.clone(),
                name: id.name.clone(),
                exe: id.exe.clone(),
                path: id.path.clone(),
                procs: 0,
                cpu: 0.0,
                mem: 0,
                commit: 0,
                io: 0.0,
                faults: 0.0,
                max_handles: 0,
                services: id.services.clone(),
            });
            g.procs += 1;
            g.cpu += ((p.cpu - cpu0).max(0) as f64 / wall * 100.0) as f32;
            g.mem += p.ws_private;
            g.commit += p.commit;
            g.io += p.io.saturating_sub(io0) as f64 / secs;
            g.faults += (p.hard_faults.saturating_sub(f0) as f64 / secs) as f32;
            g.max_handles = g.max_handles.max(p.handles);
        }
        let mut apps: Vec<AppSample> = groups.into_values().collect();
        apps.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));

        let mem = memory();
        let pdh = pdh.unwrap_or_default();
        Some(Sample {
            at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
            secs: secs as f32,
            cpu: busy(total.saturating_sub(prev.total), idle.saturating_sub(prev.idle)).clamp(0.0, 100.0),
            cores: self.cores,
            mem_total: mem.0,
            mem_avail: mem.1,
            commit: mem.2,
            commit_limit: mem.3,
            pages_in: pdh.pages_in,
            disk_busy: pdh.disk.as_ref().map(|d| d.1),
            disk: pdh.disk.map(|d| d.0),
            cpu_perf: pdh.cpu_perf,
            procs: procs.len().saturating_sub(1) as u32,
            apps,
        })
    }

    fn ident(&mut self, p: &Proc) -> Arc<Ident> {
        if let Some(id) = self.names.get(&(p.pid, p.create)) {
            return id.clone();
        }
        let path = image_path(p.pid);
        let exe: Arc<str> = p.image.as_str().into();
        let stem = p.image.strip_suffix(".exe").or_else(|| p.image.strip_suffix(".EXE")).unwrap_or(&p.image);
        let id = if p.image.eq_ignore_ascii_case("svchost.exe") {
            let svcs = self.services.get(&p.pid).map(Vec::as_slice).unwrap_or_default();
            let name = match svcs {
                [one] => format!("Service Host: {}", one.display),
                [first, rest @ ..] => format!("Service Host: {} and {} more", first.display, rest.len()),
                [] => "Service Host".to_string(),
            };
            let services = Arc::new(svcs.iter().map(|x| x.short.clone()).collect());
            Ident { key: format!("svchost:{}:{}", p.pid, p.create).into(), name: name.into(), exe, path: path.map(Into::into), services }
        } else {
            let desc = path.as_deref().and_then(|x| self.descriptions.entry(x.to_ascii_lowercase()).or_insert_with(|| file_description(x)).clone());
            let key = path.as_deref().unwrap_or(&p.image).to_ascii_lowercase();
            let name = desc.or_else(|| known_name(&p.image).map(str::to_string)).unwrap_or_else(|| stem.to_string());
            Ident { key: key.into(), name: name.into(), exe, path: path.map(Into::into), services: Arc::default() }
        };
        let id = Arc::new(id);
        self.names.insert((p.pid, p.create), id.clone());
        id
    }
}

// ---------- processes ----------

/// `SYSTEM_PROCESS_INFORMATION` as ntdll lays it out; the thread entries that follow are
/// skipped through `next`.
#[repr(C)]
struct SpiEntry {
    next: u32,
    threads: u32,
    ws_private: i64,
    hard_faults: u32,
    threads_hwm: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    name_len: u16,
    name_max: u16,
    name_buf: *const u16,
    base_priority: i32,
    pid: usize,
    ppid: usize,
    handles: u32,
    session: u32,
    key: usize,
    peak_virtual: usize,
    virtual_size: usize,
    page_faults: u32,
    peak_ws: usize,
    ws: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_nonpaged: usize,
    quota_nonpaged: usize,
    pagefile: usize,
    peak_pagefile: usize,
    private_pages: usize,
    read_ops: i64,
    write_ops: i64,
    other_ops: i64,
    read_bytes: i64,
    write_bytes: i64,
    other_bytes: i64,
}

fn read_procs(buf: &mut Vec<u64>) -> Vec<Proc> {
    let mut tries = 0;
    loop {
        let bytes = (buf.len() * 8) as u32;
        let mut need = 0u32;
        let st = unsafe { NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), bytes, &mut need) };
        if st == STATUS_INFO_LENGTH_MISMATCH && tries < 8 {
            // Processes can start between the two calls; leave room for them. Always grow,
            // in case `need` comes back too small.
            tries += 1;
            buf.resize(((need as usize / 8 + 1) * 5 / 4 + 1024).max(buf.len() * 2), 0);
            continue;
        }
        if st < 0 {
            return Vec::new();
        }
        break;
    }
    let base = buf.as_ptr().cast::<u8>();
    let mut out = Vec::with_capacity(400);
    let mut off = 0usize;
    loop {
        // SAFETY: ntdll wrote a chain of entries into `buf`, each `next` bytes after the last.
        let e = unsafe { &*base.add(off).cast::<SpiEntry>() };
        let image = if e.name_buf.is_null() {
            if e.pid == 0 { "Idle".to_string() } else { "System".to_string() }
        } else {
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(e.name_buf, e.name_len as usize / 2) })
        };
        out.push(Proc {
            pid: e.pid as u32,
            create: e.create_time,
            image,
            cpu: e.kernel_time + e.user_time,
            ws_private: e.ws_private.max(0) as u64,
            commit: e.private_pages as u64,
            io: (e.read_bytes.max(0) + e.write_bytes.max(0)) as u64,
            hard_faults: e.hard_faults,
            handles: e.handles,
        });
        if e.next == 0 {
            break;
        }
        off += e.next as usize;
    }
    out
}

/// Names for Windows processes that can't be opened to read their description.
fn known_name(image: &str) -> Option<&'static str> {
    const NAMES: &[(&str, &str)] = &[
        ("msmpeng.exe", "Microsoft Defender Antivirus"),
        ("mpdefendercoreservice.exe", "Microsoft Defender Core Service"),
        ("nissrv.exe", "Microsoft Defender Network Inspection"),
        ("csrss.exe", "Client Server Runtime"),
        ("smss.exe", "Session Manager"),
        ("wininit.exe", "Windows Start-Up Application"),
        ("services.exe", "Services and Controller App"),
        ("lsass.exe", "Local Security Authority"),
        ("wmiprvse.exe", "WMI Provider Host"),
        ("winlogon.exe", "Windows Logon"),
        ("fontdrvhost.exe", "Usermode Font Driver Host"),
        ("dwm.exe", "Desktop Window Manager"),
        ("sgrmbroker.exe", "System Guard Runtime Monitor"),
        ("securityhealthservice.exe", "Windows Security Health Service"),
    ];
    NAMES.iter().find(|(e, _)| image.eq_ignore_ascii_case(e)).map(|(_, n)| *n)
}

fn image_path(pid: u32) -> Option<String> {
    let h = Handle::valid(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// The exe's FileDescription, like "Google Chrome", if it has one.
fn file_description(path: &str) -> Option<String> {
    let w = wide_nul(path);
    let mut handle = 0u32;
    let n = unsafe { GetFileVersionInfoSizeW(w.as_ptr(), &mut handle) };
    if n == 0 {
        return None;
    }
    let mut data = vec![0u8; n as usize];
    if unsafe { GetFileVersionInfoW(w.as_ptr(), 0, n, data.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let query = |sub: &str| -> Option<&[u8]> {
        let s = wide_nul(sub);
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), s.as_ptr(), &mut p, &mut len) };
        (ok != 0 && !p.is_null() && len > 0).then(|| unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len as usize) })
    };
    let mut langs: Vec<(u16, u16)> = query("\\VarFileInfo\\Translation")
        .map(|t| t.chunks_exact(4).map(|c| (u16::from_le_bytes([c[0], c[1]]), u16::from_le_bytes([c[2], c[3]]))).collect())
        .unwrap_or_default();
    langs.extend([(0x0409, 0x04b0), (0x0409, 0x04e4)]);
    for (lang, cp) in langs {
        let s = wide_nul(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        if unsafe { VerQueryValueW(data.as_ptr().cast(), s.as_ptr(), &mut p, &mut len) } == 0 || p.is_null() || len == 0 {
            continue;
        }
        // For strings, `len` counts UTF-16 units, the trailing NUL included.
        let units = unsafe { std::slice::from_raw_parts(p.cast::<u16>(), len as usize) };
        let text = String::from_utf16_lossy(units).trim_end_matches('\0').trim().to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

/// The running services in each process.
fn services_by_pid() -> HashMap<u32, Vec<Service>> {
    let mut out: HashMap<u32, Vec<Service>> = HashMap::new();
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ENUMERATE_SERVICE) };
    if scm.is_null() {
        return out;
    }
    let mut buf: Vec<u64> = vec![0; 32 * 1024];
    let (mut need, mut count, mut resume) = (0u32, 0u32, 0u32);
    loop {
        let ok = unsafe {
            EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut need, &mut count, &mut resume, std::ptr::null())
        };
        let items = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count as usize) };
        for s in items {
            let pid = s.ServiceStatusProcess.dwProcessId;
            if pid != 0 && !s.lpServiceName.is_null() && !s.lpDisplayName.is_null() {
                let (short, display) = unsafe { (crate::win::from_wide_ptr(s.lpServiceName), crate::win::from_wide_ptr(s.lpDisplayName)) };
                out.entry(pid).or_default().push(Service { short, display });
            }
        }
        if ok != 0 || crate::win::last_error() != 234 /* ERROR_MORE_DATA */ {
            break;
        }
        if need as usize > buf.len() * 8 {
            buf.resize(need as usize / 8 + 1, 0);
        }
    }
    unsafe { CloseServiceHandle(scm) };
    out
}

// ---------- system ----------

fn ft(f: FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

/// (idle, kernel + user) processor time across all processors, in 100 ns units.
fn system_times() -> (u64, u64) {
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    if unsafe { GetSystemTimes(&mut i, &mut k, &mut u) } == 0 {
        return (0, 0);
    }
    (ft(i), ft(k) + ft(u)) // kernel time includes idle time
}

/// (physical total, physical available, commit used, commit limit) in bytes.
fn memory() -> (u64, u64, u64, u64) {
    let mut p: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    p.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    if unsafe { GetPerformanceInfo(&mut p, p.cb) } == 0 {
        return (0, 0, 0, 0);
    }
    let pg = p.PageSize as u64;
    (p.PhysicalTotal as u64 * pg, p.PhysicalAvailable as u64 * pg, p.CommitTotal as u64 * pg, p.CommitLimit as u64 * pg)
}

/// Performance counters for what the process list doesn't tell: paging, disk busy time and
/// processor speed. Counter names are the English ones, which work in every language.
struct Pdh {
    q: PDH_HQUERY,
    pages_in: PDH_HCOUNTER,
    disk_idle: PDH_HCOUNTER,
    cpu_perf: PDH_HCOUNTER,
}

#[derive(Default)]
struct PdhValues {
    pages_in: Option<f32>,
    disk: Option<(String, f32)>,
    cpu_perf: Option<f32>,
}

impl Pdh {
    fn open() -> Option<Pdh> {
        let mut q: PDH_HQUERY = std::ptr::null_mut();
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut q) } != 0 {
            return None;
        }
        let add = |path: &str| {
            let w = wide_nul(path);
            let mut c: PDH_HCOUNTER = std::ptr::null_mut();
            let r = unsafe { PdhAddEnglishCounterW(q, w.as_ptr(), 0, &mut c) };
            if r == 0 { c } else { std::ptr::null_mut() }
        };
        let p = Pdh {
            q,
            pages_in: add("\\Memory\\Pages Input/sec"),
            disk_idle: add("\\PhysicalDisk(*)\\% Idle Time"),
            cpu_perf: add("\\Processor Information(_Total)\\% Processor Performance"),
        };
        unsafe { PdhCollectQueryData(q) };
        Some(p)
    }

    fn collect(&self) -> PdhValues {
        if unsafe { PdhCollectQueryData(self.q) } != 0 {
            return PdhValues::default();
        }
        let one = |c: PDH_HCOUNTER| -> Option<f32> {
            if c.is_null() {
                return None;
            }
            let mut v = PDH_FMT_COUNTERVALUE::default();
            let r = unsafe { PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut v) };
            (r == 0 && v.CStatus <= 1).then_some(unsafe { v.Anonymous.doubleValue } as f32)
        };
        PdhValues { pages_in: one(self.pages_in), disk: self.busiest_disk(), cpu_perf: one(self.cpu_perf) }
    }

    fn busiest_disk(&self) -> Option<(String, f32)> {
        if self.disk_idle.is_null() {
            return None;
        }
        let (mut size, mut count) = (0u32, 0u32);
        let r = unsafe { PdhGetFormattedCounterArrayW(self.disk_idle, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) };
        if r != PDH_MORE_DATA || size == 0 {
            return None;
        }
        let mut buf: Vec<u64> = vec![0; size as usize / 8 + 1];
        let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        if unsafe { PdhGetFormattedCounterArrayW(self.disk_idle, PDH_FMT_DOUBLE, &mut size, &mut count, items) } != 0 {
            return None;
        }
        let items = unsafe { std::slice::from_raw_parts(items, count as usize) };
        items
            .iter()
            .filter(|i| i.FmtValue.CStatus <= 1 && !i.szName.is_null())
            .map(|i| (unsafe { crate::win::from_wide_ptr(i.szName) }, (100.0 - unsafe { i.FmtValue.Anonymous.doubleValue }).clamp(0.0, 100.0) as f32))
            .filter(|(n, _)| n != "_Total")
            .map(|(n, busy)| (disk_label(&n), busy))
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.q) };
    }
}

/// `0 C:` → `C:`; `1 D: E:` → `D: E:`; `2` → `Disk 2`.
fn disk_label(instance: &str) -> String {
    match instance.split_once(' ') {
        Some((_, letters)) if !letters.trim().is_empty() => letters.trim().to_string(),
        _ => format!("Disk {instance}"),
    }
}

pub fn uptime_secs() -> u64 {
    (unsafe { GetTickCount64() }) / 1000
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Power {
    /// The Power saver plan is active.
    pub saver_plan: bool,
    pub battery_saver: bool,
    pub on_battery: bool,
}

pub fn power() -> Power {
    const SAVER: u128 = 0xa1841308_3541_4fab_bc81_f71556f20b4a;
    let mut out = Power::default();
    let mut g: *mut windows_sys::core::GUID = std::ptr::null_mut();
    if unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut g) } == 0 && !g.is_null() {
        let x = unsafe { *g };
        out.saver_plan = x.data1 == (SAVER >> 96) as u32 && x.data2 == (SAVER >> 80) as u16 && x.data3 == (SAVER >> 64) as u16 && x.data4 == (SAVER as u64).to_be_bytes();
        unsafe { LocalFree(g.cast()) };
    }
    let mut s = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut s) } != 0 {
        out.battery_saver = s.SystemStatusFlag == 1;
        out.on_battery = s.ACLineStatus == 0;
    }
    out
}

// ---------- startup ----------

#[derive(Debug, Clone, Serialize)]
pub struct StartupItem {
    pub name: String,
    /// Where Windows finds it: "Run key (you)", "Run key (all users)", "Startup folder (you)"…
    pub location: &'static str,
    pub enabled: bool,
    pub command: String,
}

/// Programs that start when you sign in, from the Run keys and Startup folders, with the
/// on/off state Task Manager and Settings keep under `StartupApproved`. Scheduled tasks and
/// services aren't included.
pub fn startup_items() -> Vec<StartupItem> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::types::FromRegValue;
    use winreg::RegKey;
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let open = |root: &RegKey, path: &str| root.open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY).ok();
    // A missing value means enabled; the first byte is even when on and odd when off.
    let approved = |root: &RegKey, sub: &str, name: &str| -> bool {
        open(root, &format!(r"{APPROVED}\{sub}")).and_then(|k| k.get_raw_value(name).ok()).is_none_or(|v| v.bytes.first().is_none_or(|b| b & 1 == 0))
    };
    let mut out = Vec::new();
    for (root, path, sub, location) in [
        (&hkcu, RUN.to_string(), "Run", "Run key (you)"),
        (&hklm, RUN.to_string(), "Run", "Run key (all users)"),
        (&hklm, RUN.replace(r"Software\", r"Software\WOW6432Node\"), "Run32", "Run key (all users, 32-bit)"),
    ] {
        let Some(k) = open(root, &path) else { continue };
        for (name, v) in k.enum_values().flatten() {
            if name.is_empty() {
                continue;
            }
            // The value as Windows stores it, quotes and arguments included.
            let command = String::from_reg_value(&v).unwrap_or_default();
            out.push(StartupItem { enabled: approved(root, sub, &name), name, location, command });
        }
    }
    use windows_sys::Win32::UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup};
    for (root, folder, location) in [(&hkcu, FOLDERID_Startup, "Startup folder (you)"), (&hklm, FOLDERID_CommonStartup, "Startup folder (all users)")] {
        let Some(dir) = crate::win::known_folder(&folder) else { continue };
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if file.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let name = file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem).to_string();
            out.push(StartupItem { enabled: approved(root, "StartupFolder", &file), name, location, command: e.path().to_string_lossy().into_owned() });
        }
    }
    out.sort_by(|a, b| b.enabled.cmp(&a.enabled).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_layout_matches_ntdll() {
        // Offsets from the documented x64 layout of SYSTEM_PROCESS_INFORMATION.
        assert_eq!(std::mem::offset_of!(SpiEntry, create_time), 32);
        assert_eq!(std::mem::offset_of!(SpiEntry, name_buf), 64);
        assert_eq!(std::mem::offset_of!(SpiEntry, pid), 80);
        assert_eq!(std::mem::offset_of!(SpiEntry, handles), 96);
        assert_eq!(std::mem::offset_of!(SpiEntry, page_faults), 128);
        assert_eq!(std::mem::offset_of!(SpiEntry, private_pages), 200);
        assert_eq!(std::mem::offset_of!(SpiEntry, read_bytes), 232);
        assert_eq!(std::mem::size_of::<SpiEntry>(), 256);
    }

    #[test]
    fn disk_labels() {
        assert_eq!(disk_label("0 C:"), "C:");
        assert_eq!(disk_label("1 D: E:"), "D: E:");
        assert_eq!(disk_label("2"), "Disk 2");
    }

    #[test]
    fn sampler_sees_this_process() {
        let mut s = Sampler::new();
        assert!(s.tick().is_none(), "the first tick only sets the baseline");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let x = s.tick().expect("second tick");
        assert!(x.procs > 10 && x.mem_total > x.mem_avail && x.commit_limit >= x.commit);
        let me = std::env::current_exe().unwrap().to_string_lossy().to_ascii_lowercase();
        assert!(x.apps.iter().any(|a| *a.key == me), "this test's own exe is listed");
        assert!(x.apps.iter().any(|a| a.exe.eq_ignore_ascii_case("svchost.exe") && !a.services.is_empty()), "service hosts are listed with their services");
    }
}
