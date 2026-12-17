//! Turns a window of [`Sample`]s into plain-language findings: what is slowing the computer
//! down, the evidence, and what to try. Fixed rules with the thresholds spelled out below,
//! so the same readings always give the same advice. Nothing here acts on a finding.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use crate::perf::{AppSample, Power, Sample};

/// What the rules know besides the samples.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub uptime_secs: u64,
    pub startup_enabled: usize,
    pub power: Power,
    /// The Windows drive: (name like "C:", total bytes, free bytes).
    pub system_drive: Option<(String, u64, u64)>,
}

impl Context {
    /// Uptime, power and the Windows drive's space as they are now. The startup count is
    /// passed in, since callers read the startup list less often.
    pub fn now(startup_enabled: usize) -> Context {
        let drive = crate::win::windows_dir().get(..2).unwrap_or("C:").to_string();
        let system_drive = crate::win::disk_space(&format!("{drive}\\")).map(|(total, free)| (drive, total, free));
        Context { uptime_secs: crate::perf::uptime_secs(), startup_enabled, power: crate::perf::power(), system_drive }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Bad,
    Warn,
    Info,
}

/// Something the UI can offer next to a finding. Each one only opens a page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Action {
    /// A Windows Settings page, by the name `open_settings` accepts.
    Settings { page: &'static str, label: &'static str },
    /// Scan this drive in VibeTree.
    Scan { drive: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub advice: String,
    pub action: Option<Action>,
    /// Windows maintenance that usually finishes on its own.
    pub temporary: bool,
    /// The apps this finding is about, by key.
    pub apps: Vec<Arc<str>>,
}

/// One app's readings averaged over a window.
#[derive(Debug, Clone, Serialize)]
pub struct AppAvg {
    pub key: Arc<str>,
    pub name: Arc<str>,
    pub exe: Arc<str>,
    pub path: Option<Arc<str>>,
    /// For a service host, the short names of its services.
    pub services: Arc<Vec<String>>,
    pub procs: u32,
    pub cpu: f32,
    pub cpu_peak: f32,
    pub mem: u64,
    pub io: f64,
    pub faults: f32,
    /// Samples it appeared in.
    pub seen: usize,
}

// ---------- thresholds ----------

/// Rate-based rules need this many samples (seconds, at one a second) to say anything.
pub const MIN_SAMPLES: usize = 10;
/// "Most of the time": the share of samples a condition must hold in.
const MOSTLY: f32 = 0.75;
/// Whole-processor load that counts as maxed out.
const CPU_MAXED: f32 = 85.0;
/// Free memory below this share of the total counts as nearly full.
const MEM_LOW: f64 = 0.10;
/// Commit above this share of the limit is close to running out.
const COMMIT_HIGH: f64 = 0.90;
/// Pages read back from disk per second (about 1.2 MB/s) that means real paging, not noise.
const PAGING: f32 = 300.0;
/// Disk busy time that counts as saturated.
const DISK_BUSY: f32 = 90.0;
/// Growth that looks like a leak: at least this much, and this share of where it started.
const GROWTH_BYTES: u64 = 200 * 1024 * 1024;
const GROWTH_SHARE: f64 = 0.20;
/// Handles one process may hold before it looks like a leak.
const HANDLES_HIGH: u32 = 50_000;
/// The system drive is nearly full under `FREE_LOW`, or under `FREE_SHARE` of a drive that
/// also has less than `FREE_ROOMY` free; a big drive with tens of GB free is fine.
const GIB: u64 = 1024 * 1024 * 1024;
const FREE_SHARE: f64 = 0.10;
const FREE_LOW: u64 = 15 * GIB;
const FREE_ROOMY: u64 = 30 * GIB;
const FREE_CRITICAL: u64 = 5 * GIB;
const STARTUP_MANY: usize = 15;
const UPTIME_LONG: u64 = 7 * 86400;
/// Under load, a processor running below this share of its rated speed is being held back.
const SPEED_LOW: f32 = 60.0;

/// Windows maintenance that eats CPU or disk for a while and then stops, by image name.
const TEMPORARY: &[(&str, &str)] = &[
    ("searchindexer.exe", "Windows Search indexing your files"),
    ("searchprotocolhost.exe", "Windows Search indexing your files"),
    ("searchfilterhost.exe", "Windows Search indexing your files"),
    ("msmpeng.exe", "a Microsoft Defender scan"),
    ("mpdefendercoreservice.exe", "a Microsoft Defender scan"),
    ("tiworker.exe", "Windows Update installing updates"),
    ("trustedinstaller.exe", "Windows Update installing updates"),
    ("mousocoreworker.exe", "Windows Update checking for updates"),
    ("usoclient.exe", "Windows Update checking for updates"),
    ("wuauclt.exe", "Windows Update"),
    ("compattelrunner.exe", "a Windows compatibility check"),
    ("mscorsvw.exe", ".NET optimizing installed apps"),
    ("ngen.exe", ".NET optimizing installed apps"),
    ("defrag.exe", "scheduled drive optimization"),
];

fn temporary(a: &AppAvg) -> Option<&'static str> {
    let exe = a.exe.to_ascii_lowercase();
    if exe == "svchost.exe" {
        // By service short name, which unlike the display name isn't translated.
        const SERVICES: &[(&str, &str)] = &[
            ("wuauserv", "Windows Update"),
            ("usosvc", "Windows Update"),
            ("dosvc", "Windows sharing update downloads"),
            ("sysmain", "Windows preloading apps it expects you to open"),
            ("inventorysvc", "a Windows compatibility check"),
            ("bits", "background downloads, usually updates"),
        ];
        return a.services.iter().find_map(|s| SERVICES.iter().find(|(n, _)| s.eq_ignore_ascii_case(n)).map(|(_, what)| *what));
    }
    TEMPORARY.iter().find(|(e, _)| *e == exe).map(|(_, what)| *what)
}

/// Each app's readings averaged over `w`, busiest first.
pub fn averages<S: Borrow<Sample>>(w: &[S]) -> Vec<AppAvg> {
    let mut m: HashMap<Arc<str>, AppAvg> = HashMap::new();
    for s in w {
        for a in &s.borrow().apps {
            let e = m.entry(a.key.clone()).or_insert_with(|| AppAvg {
                key: a.key.clone(),
                name: a.name.clone(),
                exe: a.exe.clone(),
                path: a.path.clone(),
                services: a.services.clone(),
                procs: 0,
                cpu: 0.0,
                cpu_peak: 0.0,
                mem: 0,
                io: 0.0,
                faults: 0.0,
                seen: 0,
            });
            e.seen += 1;
            e.procs = e.procs.max(a.procs);
            e.cpu += a.cpu;
            e.cpu_peak = e.cpu_peak.max(a.cpu);
            e.mem += a.mem;
            e.io += a.io;
            e.faults += a.faults;
        }
    }
    // Averages over the whole window, so an app that ran for half of it counts half.
    let n = w.len().max(1);
    let mut out: Vec<AppAvg> = m
        .into_values()
        .map(|mut a| {
            a.cpu /= n as f32;
            a.io /= n as f64;
            a.faults /= n as f32;
            a.mem /= a.seen.max(1) as u64;
            a
        })
        .collect();
    out.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));
    out
}

/// Findings for the window `w` (oldest first), worst first.
pub fn findings<S: Borrow<Sample>>(w: &[S], ctx: &Context) -> Vec<Finding> {
    let mut out = Vec::new();
    if w.len() >= MIN_SAMPLES {
        let w: Vec<&Sample> = w.iter().map(Borrow::borrow).collect();
        let w = w.as_slice();
        let avgs = averages(w);
        let series = series(w);
        let secs = w.iter().map(|s| s.secs).sum::<f32>().round() as u32;
        let span = span(secs);
        cpu_total(w, &avgs, &span, &mut out);
        cpu_hogs(w, &avgs, &series, &span, &mut out);
        memory(w, &avgs, &span, &mut out);
        growth(w, &avgs, &series, &mut out);
        disk(w, &avgs, &span, &mut out);
        handles(w, &avgs, &mut out);
        speed(w, &span, &mut out);
    }
    space(ctx, &mut out);
    power(ctx, &mut out);
    startup(ctx, &mut out);
    uptime(ctx, &mut out);
    out.sort_by_key(|f| f.severity); // stable: rules above are already in order of importance
    out
}

/// Each app's readings in the samples it appears in, oldest first, so the rules that follow
/// one app over time don't search every sample for it.
type Series<'a> = HashMap<&'a str, Vec<&'a AppSample>>;

fn series<'a>(w: &[&'a Sample]) -> Series<'a> {
    let mut m: Series = HashMap::new();
    for s in w {
        for a in &s.apps {
            m.entry(&*a.key).or_default().push(a);
        }
    }
    m
}

fn share(w: &[&Sample], f: impl Fn(&Sample) -> bool) -> f32 {
    w.iter().filter(|s| f(s)).count() as f32 / w.len().max(1) as f32
}

fn mean(it: impl Iterator<Item = f32>) -> Option<f32> {
    let (mut sum, mut n) = (0.0, 0);
    for x in it {
        sum += x;
        n += 1;
    }
    (n > 0).then(|| sum / n as f32)
}

fn span(secs: u32) -> String {
    if secs >= 90 { format!("the last {} minutes", (secs + 30) / 60) } else { format!("the last {secs} seconds") }
}

/// Binary units with Explorer's labels, like the UI's `bytes()`.
pub fn size(b: u64) -> String {
    let b = b as f64;
    let (v, u) = if b >= 1024f64.powi(3) { (b / 1024f64.powi(3), "GB") } else if b >= 1024f64.powi(2) { (b / 1024f64.powi(2), "MB") } else { (b / 1024.0, "KB") };
    if v >= 100.0 { format!("{v:.0} {u}") } else if v >= 10.0 { format!("{v:.1} {u}") } else { format!("{v:.2} {u}") }
}

/// 64579 → "64,579".
fn thousands(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn list(apps: &[&AppAvg], val: impl Fn(&AppAvg) -> String) -> String {
    let parts: Vec<String> = apps.iter().map(|a| format!("{} ({})", a.name, val(a))).collect();
    match parts.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn cpu_total(w: &[&Sample], avgs: &[AppAvg], span: &str, out: &mut Vec<Finding>) {
    let avg = mean(w.iter().map(|s| s.cpu)).unwrap_or(0.0);
    if avg < CPU_MAXED || share(w, |s| s.cpu >= CPU_MAXED - 5.0) < MOSTLY {
        return;
    }
    let top: Vec<&AppAvg> = avgs.iter().filter(|a| a.cpu >= 5.0).take(3).collect();
    out.push(Finding {
        id: "cpu-maxed".into(),
        severity: Severity::Bad,
        title: "The processor is maxed out".into(),
        detail: format!(
            "It averaged {avg:.0}% over {span}.{}",
            if top.is_empty() { String::new() } else { format!(" Most of it went to {}.", list(&top, |a| format!("{:.0}%", a.cpu))) }
        ),
        advice: "Everything waits for the processor when it's this busy. Close or pause what you don't need right now; the findings below say more about each app.".into(),
        action: None,
        temporary: false,
        apps: top.iter().map(|a| a.key.clone()).collect(),
    });
}

fn cpu_hogs(w: &[&Sample], avgs: &[AppAvg], series: &Series, span: &str, out: &mut Vec<Finding>) {
    let cores = w.last().map_or(1, |s| s.cores).max(1);
    // One whole core, as a share of all of them; at least 5% so big machines still need real load.
    let core = (100.0 / cores as f32).max(5.0);
    let mut n = 0;
    for a in avgs.iter().filter(|a| a.cpu >= core * 0.9) {
        let busy = series.get(&*a.key).map_or(0, |v| v.iter().filter(|x| x.cpu >= core * 0.8).count()) as f32 / w.len() as f32;
        if busy < MOSTLY || n == 3 {
            continue;
        }
        n += 1;
        let what = temporary(a);
        let cores_used = a.cpu / 100.0 * cores as f32;
        out.push(Finding {
            id: format!("cpu-app:{}", a.key),
            severity: if what.is_some() { Severity::Info } else if a.cpu >= 50.0 { Severity::Bad } else { Severity::Warn },
            title: format!("{} is keeping the processor busy", a.name),
            detail: format!(
                "It used {:.0}% of the processor on average, about {cores_used:.1} of {cores} cores, for {:.0}% of {span}{}.",
                a.cpu,
                busy * 100.0,
                if a.procs > 1 { format!(", across {} processes", a.procs) } else { String::new() }
            ),
            advice: match what {
                Some(what) => format!("This is {what}. It usually finishes on its own, and leaving the PC on and idle for a while lets it finish sooner."),
                None => "If you aren't using it, close it. If it stays this busy while you're not doing anything in it, restarting or updating it often helps.".into(),
            },
            action: None,
            temporary: what.is_some(),
            apps: vec![a.key.clone()],
        });
    }
}

fn memory(w: &[&Sample], avgs: &[AppAvg], span: &str, out: &mut Vec<Finding>) {
    let Some(last) = w.last() else { return };
    let total = last.mem_total.max(1) as f64;
    let low = share(w, |s| (s.mem_avail as f64) < s.mem_total as f64 * MEM_LOW) >= 0.5;
    let paging = mean(w.iter().filter_map(|s| s.pages_in));
    let mut top: Vec<&AppAvg> = avgs.iter().filter(|a| a.seen * 2 >= w.len()).collect();
    top.sort_by(|a, b| b.mem.cmp(&a.mem));
    top.truncate(3);
    let names = list(&top, |a| size(a.mem));
    let keys: Vec<Arc<str>> = top.iter().map(|a| a.key.clone()).collect();
    let avail = w.iter().map(|s| s.mem_avail).sum::<u64>() / w.len() as u64;
    if low {
        let paging_hard = paging.is_some_and(|p| p >= PAGING);
        out.push(Finding {
            id: "memory-full".into(),
            severity: if paging_hard { Severity::Bad } else { Severity::Warn },
            title: if paging_hard { "Memory is full, so Windows is using the disk instead".into() } else { "Memory is almost full".into() },
            detail: format!(
                "Only {} of {} was free on average over {span}.{} Using the most: {names}.",
                size(avail),
                size(total as u64),
                match paging.filter(|_| paging_hard) {
                    Some(p) => format!(" Windows read {}/s of memory back from disk, which is far slower than RAM.", size((p * 4096.0) as u64)),
                    None => String::new(),
                }
            ),
            advice: "Close apps you aren't using, starting with the ones above. Browser tabs add up quickly, so closing or sleeping tabs helps. If this happens every day, more RAM is the lasting fix.".into(),
            action: None,
            temporary: false,
            apps: keys.clone(),
        });
    }
    if share(w, |s| s.commit_limit > 0 && s.commit as f64 >= s.commit_limit as f64 * COMMIT_HIGH) >= 0.5 {
        out.push(Finding {
            id: "commit-high".into(),
            severity: Severity::Warn,
            title: "Windows is close to its memory limit".into(),
            detail: format!("{} of the {} that RAM and the page file allow is in use. When it runs out, apps can crash or refuse to open.", size(last.commit), size(last.commit_limit)),
            advice: "Close the biggest apps first. If the page file has been set to a fixed size, letting Windows manage it raises the limit.".into(),
            action: None,
            temporary: false,
            apps: keys,
        });
    }
}

fn growth(w: &[&Sample], avgs: &[AppAvg], series: &Series, out: &mut Vec<Finding>) {
    let secs: f32 = w.iter().map(|s| s.secs).sum();
    if secs < 60.0 {
        return;
    }
    let mut n = 0;
    for a in avgs.iter().filter(|a| a.seen as f32 >= w.len() as f32 * 0.9) {
        let series: Vec<u64> = series.get(&*a.key).map_or(vec![], |v| v.iter().map(|x| x.mem).collect());
        // Six chunk averages that never go down (within 1%) is steady growth, not a spike.
        let k = series.len() / 6;
        if k == 0 {
            continue;
        }
        let chunks: Vec<u64> = series.chunks(k).take(6).map(|c| c.iter().sum::<u64>() / c.len() as u64).collect();
        let steady = chunks.windows(2).all(|p| p[1] as f64 >= p[0] as f64 * 0.99);
        let (first, last) = (chunks[0], *chunks.last().unwrap_or(&0));
        let grew = last.saturating_sub(first);
        if !steady || grew < GROWTH_BYTES || (grew as f64) < first as f64 * GROWTH_SHARE || n == 2 {
            continue;
        }
        n += 1;
        out.push(Finding {
            id: format!("mem-growth:{}", a.key),
            severity: Severity::Warn,
            title: format!("{}'s memory keeps growing", a.name),
            detail: format!("It went from {} to {} in {} and didn't come back down.", size(first), size(last), span(secs.round() as u32).trim_start_matches("the last ")),
            advice: "Some growth is normal while an app opens files or loads pages. If it keeps climbing for many minutes, it may be leaking memory: save your work and restart it.".into(),
            action: None,
            temporary: false,
            apps: vec![a.key.clone()],
        });
    }
}

fn disk(w: &[&Sample], avgs: &[AppAvg], span: &str, out: &mut Vec<Finding>) {
    let busy = share(w, |s| s.disk_busy.is_some_and(|b| b >= DISK_BUSY));
    if busy < MOSTLY {
        return;
    }
    let name = w.iter().rev().find_map(|s| s.disk.clone()).unwrap_or_else(|| "A disk".into());
    let mut top: Vec<&AppAvg> = avgs.iter().filter(|a| a.io >= 1024.0 * 1024.0).collect();
    top.sort_by(|a, b| b.io.total_cmp(&a.io));
    top.truncate(3);
    let what = top.first().and_then(|a| temporary(a));
    out.push(Finding {
        id: "disk-busy".into(),
        severity: if what.is_some() { Severity::Info } else { Severity::Warn },
        title: format!("{name} is busy all the time"),
        detail: format!(
            "The disk was over {DISK_BUSY:.0}% busy for {:.0}% of {span}.{}",
            busy * 100.0,
            if top.is_empty() { String::new() } else { format!(" Reading and writing the most: {}.", list(&top, |a| format!("{}/s", size(a.io as u64)))) }
        ),
        advice: match what {
            Some(what) => format!("Most of it is {what}, which usually finishes on its own."),
            None => "Apps that open files wait their turn while the disk is this busy. Let large copies, installs or scans finish. If this is a hard drive rather than an SSD, an SSD is the biggest speed-up for this.".into(),
        },
        action: None,
        temporary: what.is_some(),
        apps: top.iter().map(|a| a.key.clone()).collect(),
    });
}

fn handles(w: &[&Sample], avgs: &[AppAvg], out: &mut Vec<Finding>) {
    let Some(last) = w.last() else { return };
    for x in last.apps.iter().filter(|x| x.max_handles >= HANDLES_HIGH).take(2) {
        let name = avgs.iter().find(|a| a.key == x.key).map_or(x.name.clone(), |a| a.name.clone());
        out.push(Finding {
            id: format!("handles:{}", x.key),
            severity: Severity::Warn,
            title: format!("{name} holds an unusual number of handles"),
            detail: format!("One of its processes has {} open handles. Most apps stay under 10,000.", thousands(x.max_handles as u64)),
            advice: "That usually means it's leaking resources, which slows Windows down over time. Restarting the app frees them; for a part of Windows, restarting Windows does.".into(),
            action: None,
            temporary: false,
            apps: vec![x.key.clone()],
        });
    }
}

fn speed(w: &[&Sample], span: &str, out: &mut Vec<Finding>) {
    let loaded: Vec<&Sample> = w.iter().copied().filter(|s| s.cpu >= 50.0 && s.cpu_perf.is_some()).collect();
    if loaded.len() < MIN_SAMPLES {
        return;
    }
    let p = mean(loaded.iter().filter_map(|s| s.cpu_perf)).unwrap_or(100.0);
    if p >= SPEED_LOW {
        return;
    }
    out.push(Finding {
        id: "cpu-slow".into(),
        severity: Severity::Warn,
        title: "The processor is running slower than it should".into(),
        detail: format!("While busy during {span}, it ran at {p:.0}% of its rated speed."),
        advice: "That's usually power saving or heat. Plug the PC in, check the power mode, and make sure its vents aren't blocked or full of dust.".into(),
        action: Some(Action::Settings { page: "powersleep", label: "Open power settings" }),
        temporary: false,
        apps: vec![],
    });
}

fn space(ctx: &Context, out: &mut Vec<Finding>) {
    let Some((drive, total, free)) = ctx.system_drive.clone() else { return };
    let low = free < FREE_LOW || ((free as f64) < total as f64 * FREE_SHARE && free < FREE_ROOMY);
    if total == 0 || !low {
        return;
    }
    let bad = free < FREE_CRITICAL;
    out.push(Finding {
        id: "space-low".into(),
        severity: if bad { Severity::Bad } else { Severity::Warn },
        title: format!("{drive} is nearly full"),
        detail: format!("{} free of {}.", size(free), size(total)),
        advice: "Windows needs free space on its own drive for memory paging and updates; when it runs short, everything slows down and updates fail. Scan it to see what's taking the space.".into(),
        action: Some(Action::Scan { drive }),
        temporary: false,
        apps: vec![],
    });
}

fn power(ctx: &Context, out: &mut Vec<Finding>) {
    let p = ctx.power;
    if !p.saver_plan && !p.battery_saver {
        return;
    }
    out.push(Finding {
        id: "power-saving".into(),
        severity: Severity::Info,
        title: "Power saving is on".into(),
        detail: if p.battery_saver { "Battery saver is on, which limits the processor and background apps.".into() } else { "The Power saver plan is active, which keeps the processor slow.".into() },
        advice: if p.on_battery { "That's sensible on battery. Plug in when you need full speed.".into() } else { "You're plugged in, so switching to a balanced plan or power mode gives you full speed.".into() },
        action: Some(Action::Settings { page: "powersleep", label: "Open power settings" }),
        temporary: false,
        apps: vec![],
    });
}

fn startup(ctx: &Context, out: &mut Vec<Finding>) {
    if ctx.startup_enabled < STARTUP_MANY {
        return;
    }
    out.push(Finding {
        id: "startup-many".into(),
        severity: Severity::Info,
        title: format!("{} programs start with Windows", ctx.startup_enabled),
        detail: "Each one adds to sign-in time, and many keep running in the background afterwards.".into(),
        advice: "Turn off the ones you don't need right away. Turning one off doesn't uninstall it; you can still open it yourself.".into(),
        action: Some(Action::Settings { page: "startupapps", label: "Open Startup apps" }),
        temporary: false,
        apps: vec![],
    });
}

fn uptime(ctx: &Context, out: &mut Vec<Finding>) {
    if ctx.uptime_secs < UPTIME_LONG {
        return;
    }
    out.push(Finding {
        id: "uptime-long".into(),
        severity: Severity::Info,
        title: format!("Windows hasn't restarted in {} days", ctx.uptime_secs / 86400),
        detail: "With Fast Startup on, shutting down doesn't count: only Restart starts Windows fresh.".into(),
        advice: "Restart (not shut down) to clear out leaked memory and finish installing pending updates.".into(),
        action: None,
        temporary: false,
        apps: vec![],
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;
    const MB: u64 = 1024 * 1024;

    fn app(key: &str, exe: &str, cpu: f32, mem: u64) -> AppSample {
        AppSample { key: key.into(), name: key.into(), exe: exe.into(), path: None, services: Arc::default(), procs: 1, cpu, mem, commit: mem, io: 0.0, faults: 0.0, max_handles: 500 }
    }

    fn sample(cpu: f32, apps: Vec<AppSample>) -> Sample {
        Sample {
            at: 0,
            secs: 1.0,
            cpu,
            cores: 8,
            mem_total: 16 * GB,
            mem_avail: 8 * GB,
            commit: 10 * GB,
            commit_limit: 24 * GB,
            pages_in: Some(0.0),
            disk_busy: Some(5.0),
            disk: Some("C:".into()),
            cpu_perf: Some(100.0),
            procs: 200,
            apps,
        }
    }

    fn ids(f: &[Finding]) -> Vec<&str> {
        f.iter().map(|f| f.id.as_str()).collect()
    }

    #[test]
    fn a_quiet_minute_finds_nothing() {
        let w: Vec<Sample> = (0..60).map(|_| sample(8.0, vec![app("Chrome", "chrome.exe", 3.0, GB)])).collect();
        assert!(findings(&w, &Context::default()).is_empty());
    }

    #[test]
    fn too_few_samples_skip_the_rate_rules() {
        let w: Vec<Sample> = (0..5).map(|_| sample(99.0, vec![app("Spin", "spin.exe", 95.0, GB)])).collect();
        assert!(findings(&w, &Context::default()).is_empty());
    }

    #[test]
    fn a_busy_app_is_named() {
        let w: Vec<Sample> = (0..60).map(|_| sample(30.0, vec![app("Spin", "spin.exe", 13.0, GB), app("Chrome", "chrome.exe", 2.0, GB)])).collect();
        let f = findings(&w, &Context::default());
        assert_eq!(ids(&f), ["cpu-app:Spin"]);
        assert_eq!(f[0].severity, Severity::Warn);
        assert!(f[0].detail.contains("about 1.0 of 8 cores"), "{}", f[0].detail);
    }

    #[test]
    fn a_short_burst_is_not_sustained() {
        let w: Vec<Sample> = (0..60).map(|i| sample(20.0, vec![app("Spin", "spin.exe", if i < 20 { 40.0 } else { 1.0 }, GB)])).collect();
        assert!(findings(&w, &Context::default()).is_empty());
    }

    #[test]
    fn windows_maintenance_is_marked_temporary() {
        let w: Vec<Sample> = (0..60).map(|_| sample(25.0, vec![app("Antimalware Service Executable", "MsMpEng.exe", 20.0, GB)])).collect();
        let f = findings(&w, &Context::default());
        assert_eq!(f.len(), 1);
        assert!(f[0].temporary && f[0].severity == Severity::Info);
        assert!(f[0].advice.contains("Defender"));
    }

    #[test]
    fn service_hosts_are_matched_by_service_name() {
        let mut a = app("svchost:wuauserv", "svchost.exe", 20.0, GB);
        a.name = "Service Host: Windows-Update".into(); // a translated display name
        a.services = Arc::new(vec!["wuauserv".into()]);
        let w: Vec<Sample> = (0..60).map(|_| sample(25.0, vec![a.clone()])).collect();
        let f = findings(&w, &Context::default());
        assert!(f[0].temporary && f[0].advice.contains("Windows Update"), "{:?}", f[0]);
        a.services = Arc::new(vec!["Dnscache".into()]);
        let w: Vec<Sample> = (0..60).map(|_| sample(25.0, vec![a.clone()])).collect();
        assert!(!findings(&w, &Context::default())[0].temporary);
    }

    #[test]
    fn maxed_processor_names_the_top_apps() {
        let w: Vec<Sample> = (0..30).map(|_| sample(97.0, vec![app("A", "a.exe", 60.0, GB), app("B", "b.exe", 30.0, GB)])).collect();
        let f = findings(&w, &Context::default());
        assert_eq!(f[0].id, "cpu-maxed");
        assert!(f[0].detail.contains("A (60%) and B (30%)"), "{}", f[0].detail);
        assert_eq!(f[1].id, "cpu-app:A");
        assert_eq!(f[1].severity, Severity::Bad);
    }

    #[test]
    fn full_memory_with_paging_is_bad() {
        let w: Vec<Sample> = (0..30)
            .map(|_| {
                let mut s = sample(20.0, vec![app("Chrome", "chrome.exe", 2.0, 6 * GB), app("Teams", "teams.exe", 1.0, 2 * GB)]);
                s.mem_avail = GB;
                s.pages_in = Some(900.0);
                s
            })
            .collect();
        let f = findings(&w, &Context::default());
        assert_eq!(f[0].id, "memory-full");
        assert_eq!(f[0].severity, Severity::Bad);
        assert!(f[0].detail.contains("Chrome (6.00 GB) and Teams (2.00 GB)"), "{}", f[0].detail);
    }

    #[test]
    fn full_memory_without_paging_is_a_warning() {
        let w: Vec<Sample> = (0..30)
            .map(|_| {
                let mut s = sample(20.0, vec![app("Chrome", "chrome.exe", 2.0, 6 * GB)]);
                s.mem_avail = GB;
                s
            })
            .collect();
        let f = findings(&w, &Context::default());
        assert_eq!((f[0].id.as_str(), f[0].severity), ("memory-full", Severity::Warn));
    }

    #[test]
    fn steady_growth_looks_like_a_leak() {
        let w: Vec<Sample> = (0..120).map(|i| sample(10.0, vec![app("Leaky", "leaky.exe", 1.0, 500 * MB + i * 4 * MB)])).collect();
        let f = findings(&w, &Context::default());
        assert_eq!(ids(&f), ["mem-growth:Leaky"]);
    }

    #[test]
    fn growth_that_comes_back_down_is_not_a_leak() {
        let w: Vec<Sample> = (0..120u64).map(|i| sample(10.0, vec![app("Wavy", "wavy.exe", 1.0, 500 * MB + if i < 60 { i * 8 * MB } else { (120 - i) * 8 * MB })])).collect();
        assert!(findings(&w, &Context::default()).is_empty());
    }

    #[test]
    fn a_saturated_disk_names_who_uses_it() {
        let w: Vec<Sample> = (0..30)
            .map(|_| {
                let mut a = app("Backup", "backup.exe", 2.0, GB);
                a.io = 80.0 * MB as f64;
                let mut s = sample(20.0, vec![a]);
                s.disk_busy = Some(99.0);
                s
            })
            .collect();
        let f = findings(&w, &Context::default());
        assert_eq!(ids(&f), ["disk-busy"]);
        assert!(f[0].title.starts_with("C:") && f[0].detail.contains("Backup (80.0 MB/s)"), "{:?}", f[0]);
    }

    #[test]
    fn slow_processor_under_load() {
        let w: Vec<Sample> = (0..30)
            .map(|_| {
                let mut s = sample(70.0, vec![]);
                s.cpu_perf = Some(40.0);
                s
            })
            .collect();
        assert_eq!(ids(&findings(&w, &Context::default())), ["cpu-slow"]);
    }

    #[test]
    fn handle_counts_read_well() {
        let mut a = app("Audio", "audiodg.exe", 0.2, 10 * MB);
        a.max_handles = 64579;
        let w: Vec<Sample> = (0..20).map(|_| sample(5.0, vec![a.clone()])).collect();
        let f = findings(&w, &Context::default());
        assert!(f[0].detail.contains("64,579 open handles"), "{}", f[0].detail);
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000_000), "1,000,000");
    }

    #[test]
    fn context_rules() {
        let ctx = Context {
            uptime_secs: 12 * 86400,
            startup_enabled: 22,
            power: Power { saver_plan: true, battery_saver: false, on_battery: false },
            system_drive: Some(("C:".into(), 500 * GB, 20 * GB)),
        };
        let f = findings::<Sample>(&[], &ctx);
        assert_eq!(ids(&f), ["space-low", "power-saving", "startup-many", "uptime-long"]);
        assert_eq!(f[0].action, Some(Action::Scan { drive: "C:".into() }));
        assert!(f[3].title.contains("12 days"));
        for (total, free) in [(500 * GB, 200 * GB), (1858 * GB, 92 * GB)] {
            let roomy = Context { system_drive: Some(("C:".into(), total, free)), ..Context::default() };
            assert!(findings::<Sample>(&[], &roomy).is_empty(), "{free} free of {total}");
        }
        let tiny = Context { system_drive: Some(("C:".into(), 128 * GB, 3 * GB)), ..Context::default() };
        assert_eq!(findings::<Sample>(&[], &tiny)[0].severity, Severity::Bad);
    }
}
