//! `vt` — VibeTree from the command line.
//!
//! ```text
//! vt scan <path>              folder-by-folder scan (no admin needed)
//! vt fast <letter>            read the NTFS file table directly (admin)
//!   options: --top N   --save file.vts   --json
//! vt open <file.vts>          summarise a saved snapshot
//! vt volumes                  list drives
//! vt plan [file.vts]          what to remove to free space, least regret first (removes nothing)
//!   options: --free 30G   --drive C:   --json
//! ```

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use vt_core::{analyze, mft, plan, snapshot, walk, win, Progress, Tree};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let top: usize = opt("--top").and_then(|v| v.parse().ok()).unwrap_or(15);
    let target = args.get(1).filter(|a| !a.starts_with("--")).cloned();
    match cmd {
        "scan" | "fast" => {
            let target = target.ok_or_else(|| anyhow::anyhow!("usage: vt {cmd} <target>"))?;
            let progress = Arc::new(Progress::default());
            let ticker = spawn_ticker(progress.clone());
            let tree = if cmd == "fast" {
                let letter = target.chars().next().unwrap_or('C');
                mft::scan_volume(letter, &progress)?
            } else {
                walk::scan(&target, &progress)?
            };
            progress.cancel.store(true, Relaxed); // stops the ticker
            let _ = ticker.join();
            eprint!("\r{:80}\r", "");
            if let Some(out) = opt("--save") {
                snapshot::save(&tree, &PathBuf::from(out))?;
            }
            report(&tree, top, args.iter().any(|a| a == "--json"));
        }
        "open" => {
            let p = target.ok_or_else(|| anyhow::anyhow!("usage: vt open <file.vts>"))?;
            let t0 = std::time::Instant::now();
            let tree = snapshot::load(&PathBuf::from(p))?;
            eprintln!("loaded in {:.2?}", t0.elapsed());
            report(&tree, top, args.iter().any(|a| a == "--json"));
        }
        "clean" => {
            // Read-only: lists what the cleanup packs would find. Optional snapshot for project folders.
            let tree = target.map(|p| snapshot::load(&PathBuf::from(p))).transpose()?;
            let t0 = std::time::Instant::now();
            let items = vt_core::cleanup::scan(tree.as_ref(), win::now_unix());
            eprintln!("measured in {:.2?}", t0.elapsed());
            for i in &items {
                println!("{:>10}  {:9} {:12} {}{}", gb(i.bytes), i.pack, format!("{:?}", i.tier), i.name, if i.admin { "  (admin)" } else { "" });
                for d in i.details.iter().take(5) {
                    println!("{:>22}  {} {}", gb(d.bytes), d.label, d.note);
                }
            }
            if let Some(t) = &tree {
                let arts = vt_core::cleanup::project_artifacts(t);
                let total = arts.iter().fold(0u64, |s, a| s.saturating_add(a.bytes));
                println!("\n{} project build folders, {}", arts.len(), gb(total));
                for a in arts.iter().take(top) {
                    println!("{:>10}  {:12} {}  ({})", gb(a.bytes), a.kind, a.project_path, a.rebuild);
                }
            }
        }
        "plan" => {
            // Read-only: prints what the "Free up space" planner would pick.
            let goal = opt("--free").map(|v| size(&v).ok_or_else(|| anyhow::anyhow!("--free takes a size like 30G or 500M"))).transpose()?;
            let tree = target.map(|p| snapshot::load(&PathBuf::from(p))).transpose()?;
            let drive = opt("--drive").or_else(|| tree.as_ref().map(|t| t.meta.root_path.clone()).filter(|r| r.as_bytes().get(1) == Some(&b':'))).unwrap_or_else(win::windows_dir);
            let drive = drive.get(..2).ok_or_else(|| anyhow::anyhow!("--drive takes a drive like C:"))?.to_uppercase();
            let now = win::now_unix();
            let items = vt_core::cleanup::scan(tree.as_ref(), now);
            let steps = plan::gather(&drive, tree.as_ref(), &items, &[], now);
            let picks = plan::pick(&steps, goal.unwrap_or(u64::MAX));
            let gets = plan::total(&picks);
            if args.iter().any(|a| a == "--json") {
                println!("{}", serde_json::json!({ "drive": drive, "goal": goal, "frees": gets, "picks": picks.iter().map(|s| &s.key).collect::<Vec<_>>(), "steps": steps }));
                return Ok(());
            }
            for s in &picks {
                println!("{:>10}{} {:8} {}{}\n{:>12} {}", gb(s.bytes), if s.about { "~" } else { " " }, format!("{:?}", s.level), s.name, if s.admin { "  (admin)" } else { "" }, "", s.cost);
            }
            for i in items.iter().filter(|i| i.id == "virtual-disks") {
                for d in &i.details {
                    println!("\n{}: {} on disk, {}", d.label, gb(d.bytes), d.reclaimable.map_or("couldn't be measured".into(), |r| format!("about {} can come back (see Cleanup, Windows features)", gb(r))));
                }
            }
            println!("\n{} on {drive} from {} entries. Nothing was removed.", gb(gets), picks.len());
            if goal.is_some_and(|g| gets < g) {
                println!("That is everything VibeTree would pick by itself. These are your call:");
                for s in steps.iter().filter(|s| s.level == plan::Level::Yours).take(top) {
                    println!("{:>10}{} {}  {}", gb(s.bytes), if s.about { "~" } else { " " }, s.name, s.path);
                }
            }
        }
        "apps" => {
            let tree = target.map(|p| snapshot::load(&PathBuf::from(p))).transpose()?;
            let now = win::now_unix();
            let (apps, tracking) = vt_core::apps::list(tree.as_ref(), now);
            println!("{} apps. {}", apps.len(), tracking.note);
            for a in apps.iter().take(top) {
                let used = if a.last_used > 0 { vt_core::apps::ymd(a.last_used) } else { "unknown".into() };
                println!("{:>10} {:8} {:<10} c{} {:6} {:12} {}", gb(a.bytes), a.size_source, used, a.confidence, a.mode, a.kind, a.name);
            }
        }
        "perf" => {
            // Read-only: samples once a second, then prints the busiest apps and the findings.
            let secs: usize = target.and_then(|s| s.parse().ok()).unwrap_or(15);
            let mut s = vt_core::perf::Sampler::new();
            s.tick();
            let mut w = Vec::new();
            for i in 0..secs {
                std::thread::sleep(std::time::Duration::from_secs(1));
                w.extend(s.tick());
                eprint!("\r  {}/{secs} s  ", i + 1);
            }
            eprintln!();
            let last = w.last().ok_or_else(|| anyhow::anyhow!("no samples"))?;
            println!(
                "{} cores, CPU {:.0}%, memory {} free of {}, commit {} of {}, paging {:?}/s, disk {:?} {:?}% busy, speed {:?}%",
                last.cores,
                last.cpu,
                gb(last.mem_avail),
                gb(last.mem_total),
                gb(last.commit),
                gb(last.commit_limit),
                last.pages_in,
                last.disk,
                last.disk_busy,
                last.cpu_perf
            );
            for a in vt_core::findings::averages(&w).iter().take(top) {
                println!("{:>6.1}%  {:>10}  {:>10}/s  {:>3}  {}  ({})", a.cpu, gb(a.mem), gb(a.io as u64), a.procs, a.name, a.exe);
            }
            let startup = vt_core::perf::startup_items();
            let enabled = startup.iter().filter(|i| i.enabled).count();
            println!("\n{} startup items, {enabled} enabled", startup.len());
            for f in vt_core::findings::findings(&w, &vt_core::findings::Context::now(enabled)) {
                println!("\n[{:?}] {}\n  {}\n  {}", f.severity, f.title, f.detail, f.advice);
            }
        }
        "volumes" => {
            for v in win::volumes() {
                println!("{:4} {:8} {:10} {:>10} {:>10} free  {}", v.root, v.fs, v.kind, gb(v.total), gb(v.free), v.label);
            }
        }
        _ => {
            println!("vt scan <path> | vt fast <letter> | vt open <file.vts> | vt volumes | vt plan [file.vts] [--free 30G] [--drive C:]\n  options: --top N  --save file.vts  --json");
        }
    }
    Ok(())
}

fn spawn_ticker(p: Arc<Progress>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !p.cancel.load(Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let total = p.records_total.load(Relaxed);
            if total > 0 {
                eprint!("\r  records {}/{}  ", p.records.load(Relaxed), total);
            } else {
                eprint!("\r  {} files  {} folders  {}  ", p.files.load(Relaxed), p.dirs.load(Relaxed), gb(p.bytes.load(Relaxed)));
            }
        }
    })
}

/// "30G", "1.5 TB" or "500m" in bytes, in the binary units Explorer uses.
fn size(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_uppercase();
    let s = s.strip_suffix('B').unwrap_or(&s).trim_end();
    let (n, unit) = match s.char_indices().last()? {
        (i, 'M') => (&s[..i], 1u64 << 20),
        (i, 'G') => (&s[..i], 1 << 30),
        (i, 'T') => (&s[..i], 1 << 40),
        _ => return None,
    };
    let n: f64 = n.trim().parse().ok()?;
    (n > 0.0 && n < 1e6).then(|| (n * unit as f64) as u64)
}

fn gb(b: u64) -> String {
    let b = b as f64;
    if b >= 1e12 {
        format!("{:.2} TB", b / 1e12)
    } else if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

fn report(t: &Tree, top: usize, json: bool) {
    let m = &t.meta;
    if json {
        let kids: Vec<_> = t.children(0).take(top).map(|c| serde_json_like(t, c)).collect();
        println!("{{\"root\":{:?},\"mode\":{:?},\"ms\":{},\"nodes\":{},\"files\":{},\"size\":{},\"alloc\":{},\"children\":[{}]}}", m.root_path, m.mode, m.duration_ms, t.len(), t.files(0), t.size(0), t.alloc(0), kids.join(","));
        return;
    }
    println!("{}  ({} scan, {:.2}s, {} nodes, {} files, {} folders unreadable)", m.root_path, m.mode, m.duration_ms as f64 / 1000.0, t.len(), t.files(0), m.denied);
    println!("  size {}   on disk {}", gb(t.size(0)), gb(t.alloc(0)));
    if m.volume_total > 0 {
        let used = m.volume_total.saturating_sub(m.volume_free);
        println!("  volume {} used of {}  (scan accounts for {:.1}% of used)", gb(used), gb(m.volume_total), t.alloc(0) as f64 * 100.0 / used.max(1) as f64);
    }
    println!("\nLargest folders and files at the top level:");
    for c in t.children(0).take(top) {
        println!("  {:>10}  {}{}", gb(t.alloc(c)), t.name(c), if t.is_dir(c) { "\\" } else { "" });
    }
    println!("\nLargest files:");
    for f in t.top_files(0, top) {
        println!("  {:>10}  {}", gb(t.alloc(f)), t.path(f));
    }
    let b = analyze::breakdown(t, 0, win::now_unix(), 8);
    println!("\nBy type:");
    for (k, &bytes) in b.cats.iter().enumerate() {
        if bytes > 0 {
            println!("  {:>10}  {}", gb(bytes), b.cat_names[k]);
        }
    }
}

fn serde_json_like(t: &Tree, c: u32) -> String {
    format!("{{\"name\":{:?},\"alloc\":{},\"size\":{},\"files\":{}}}", t.name(c), t.alloc(c), t.size(c), t.files(c))
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes() {
        assert_eq!(size("30G"), Some(30 << 30));
        assert_eq!(size("1.5 tb"), Some(3 << 39));
        assert_eq!(size("500m"), Some(500 << 20));
        for bad in ["", "G", "30", "-3G", "NaNG", "infG", "\u{e9}"] {
            assert_eq!(size(bad), None, "{bad}");
        }
    }
}
