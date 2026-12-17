//! Commands for the Performance view. One sampler thread reads processes and system counters
//! once a second while the view is open or a recording runs and sleeps otherwise; it keeps
//! the last few minutes, and the rules in `vt_core::findings` turn them into findings. Nothing here changes a process or
//! a setting; `open_settings` only opens a Settings page.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::State;
use vt_core::findings::{self, AppAvg, Context, Finding};
use vt_core::perf::{Power, Sample, Sampler, StartupItem};

use crate::{applog, err, Res, Shared};

/// Samples kept: five minutes at one a second.
const KEEP: usize = 300;
/// Live findings look at the last minute.
const LIVE: usize = 60;
/// The sampler pauses this long after the view stops asking, unless a recording runs.
const IDLE: Duration = Duration::from_secs(5);
/// A pause longer than this leaves a gap, so the history starts over.
const GAP: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct PerfState {
    d: Mutex<Data>,
    /// Wakes the paused sampler.
    wake: Condvar,
}

impl PerfState {
    /// The data even after a panic elsewhere; a half-done sample is harmless here, and a
    /// poisoned lock would otherwise fail every poll from then on.
    fn lock(&self) -> MutexGuard<'_, Data> {
        self.d.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(Default)]
struct Data {
    /// The sampler thread exists (running or paused).
    thread: bool,
    wanted_until: Option<Instant>,
    ring: VecDeque<Arc<Sample>>,
    last: Option<Instant>,
    rec: Option<Recording>,
    report: Option<Arc<Report>>,
    startup: Option<(Instant, Arc<Vec<StartupItem>>)>,
}

struct Recording {
    started: u64,
    want: usize,
    samples: Vec<Arc<Sample>>,
}

#[derive(Serialize)]
pub struct Report {
    /// Unix milliseconds.
    started: u64,
    seconds: f32,
    samples: usize,
    findings: Vec<Finding>,
    apps: Vec<AppAvg>,
    /// Averages over the recording.
    cpu: f32,
    mem_used: u64,
    mem_total: u64,
}

#[derive(Serialize)]
struct Point {
    cpu: f32,
    mem: f32,
    disk: Option<f32>,
}

#[derive(Serialize)]
struct RecDto {
    elapsed: usize,
    total: usize,
}

#[derive(Serialize)]
pub struct PollDto {
    sample: Option<Arc<Sample>>,
    /// Up to the last 60 samples, oldest first, for the gauges' sparklines.
    history: Vec<Point>,
    findings: Vec<Finding>,
    /// Samples the live findings are based on; under `findings::MIN_SAMPLES` only the
    /// drive, power, startup and uptime rules run.
    window: usize,
    min_window: usize,
    recording: Option<RecDto>,
    report: Option<Arc<Report>>,
    uptime_secs: u64,
    power: Power,
    startup_enabled: usize,
    startup_total: usize,
}

impl Data {
    /// Someone wants samples: the view polled recently, or a recording runs.
    fn active(&self) -> bool {
        self.wanted_until.is_some_and(|t| t > Instant::now()) || self.rec.is_some()
    }

    fn startup(&mut self) -> Arc<Vec<StartupItem>> {
        match &self.startup {
            Some((at, items)) if at.elapsed() < Duration::from_secs(60) => items.clone(),
            _ => {
                let items = Arc::new(vt_core::perf::startup_items());
                self.startup = Some((Instant::now(), items.clone()));
                items
            }
        }
    }
}

/// Starts the sampler thread the first time, and wakes it if it's paused. Call with the lock held.
fn ensure_running(shared: &Shared, d: &mut Data) {
    if !d.thread {
        d.thread = true;
        let s = shared.clone();
        std::thread::spawn(move || sample_loop(&s));
    }
    shared.perf.wake.notify_one();
}

/// Runs for the life of the app, so the sampler's name and service caches are kept between
/// visits to the view. Pauses on the condvar while nobody wants samples.
fn sample_loop(shared: &Shared) {
    /// If a tick panics, lets the next poll start a new thread.
    struct Restart<'a>(&'a Shared);
    impl Drop for Restart<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                self.0.perf.lock().thread = false;
            }
        }
    }
    let _restart = Restart(shared);
    let perf = &shared.perf;
    let mut sampler = Sampler::new();
    let mut fresh = true;
    loop {
        {
            let mut d = perf.lock();
            if !d.active() {
                while !d.active() {
                    d = perf.wake.wait(d).unwrap_or_else(|e| e.into_inner());
                }
                fresh = true;
            }
            if fresh && d.last.is_some_and(|t| t.elapsed() > GAP) {
                d.ring.clear(); // the history would jump across the pause
            }
        }
        if fresh {
            // After a pause the next reading would average over all of it; start from now.
            sampler.tick();
            fresh = false;
        }
        std::thread::sleep(Duration::from_secs(1));
        let Some(s) = sampler.tick() else { continue };
        let s = Arc::new(s);
        let mut d = perf.lock();
        let done = d.rec.as_mut().is_some_and(|r| {
            r.samples.push(s.clone());
            r.samples.len() >= r.want
        });
        if let Some(r) = d.rec.take_if(|_| done) {
            let enabled = d.startup().iter().filter(|i| i.enabled).count();
            d.report = Some(Arc::new(build_report(r, &Context::now(enabled))));
        }
        d.ring.push_back(s);
        while d.ring.len() > KEEP {
            d.ring.pop_front();
        }
        d.last = Some(Instant::now());
    }
}

fn build_report(r: Recording, ctx: &Context) -> Report {
    let w = &r.samples;
    let found = findings::findings(w, ctx);
    let n = w.len().max(1);
    let rep = Report {
        started: r.started,
        seconds: w.iter().map(|s| s.secs).sum(),
        samples: w.len(),
        apps: findings::averages(w).into_iter().take(40).collect(),
        cpu: w.iter().map(|s| s.cpu).sum::<f32>() / n as f32,
        mem_used: w.iter().map(|s| s.mem_total.saturating_sub(s.mem_avail)).sum::<u64>() / n as u64,
        mem_total: w.last().map_or(0, |s| s.mem_total),
        findings: found,
    };
    // Counts only: app names stay out of the log.
    let count = |sev| rep.findings.iter().filter(|f| f.severity == sev).count();
    use findings::Severity::*;
    applog::info(format!(
        "performance recording: {} samples over {:.0} s, {} findings ({} bad, {} warn, {} info)",
        rep.samples,
        rep.seconds,
        rep.findings.len(),
        count(Bad),
        count(Warn),
        count(Info)
    ));
    rep
}

/// The latest reading, history and live findings. Keeps the sampler running for a few more
/// seconds; the view calls this once a second while it's showing.
#[tauri::command]
pub async fn perf_poll(state: State<'_, Shared>) -> Res<PollDto> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut d = shared.perf.lock();
        d.wanted_until = Some(Instant::now() + IDLE);
        ensure_running(&shared, &mut d);
        let startup = d.startup();
        let live: Vec<Arc<Sample>> = d.ring.iter().skip(d.ring.len().saturating_sub(LIVE)).cloned().collect();
        let recording = d.rec.as_ref().map(|r| RecDto { elapsed: r.samples.len(), total: r.want });
        let report = d.report.clone();
        drop(d); // the rules and system readings below don't need the sampler waiting
        let enabled = startup.iter().filter(|i| i.enabled).count();
        let ctx = Context::now(enabled);
        let history = live
            .iter()
            .map(|s| Point { cpu: s.cpu, mem: if s.mem_total > 0 { (1.0 - s.mem_avail as f64 / s.mem_total as f64) as f32 * 100.0 } else { 0.0 }, disk: s.disk_busy })
            .collect();
        Ok(PollDto {
            sample: live.last().cloned(),
            history,
            findings: findings::findings(&live, &ctx),
            window: live.len(),
            min_window: findings::MIN_SAMPLES,
            recording,
            report,
            uptime_secs: ctx.uptime_secs,
            power: ctx.power,
            startup_enabled: enabled,
            startup_total: startup.len(),
        })
    })
    .await
    .map_err(err)?
}

/// Starts a recording of `seconds` samples (10 to 600). It keeps going if the view is hidden.
#[tauri::command]
pub fn perf_record(state: State<'_, Shared>, seconds: u32) -> Res<()> {
    let shared = state.inner();
    let mut d = shared.perf.lock();
    if d.rec.is_some() {
        return Err("A recording is already running.".into());
    }
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64);
    d.rec = Some(Recording { started, want: seconds.clamp(10, 600) as usize, samples: Vec::new() });
    ensure_running(shared, &mut d);
    Ok(())
}

/// Stops a recording early. `keep` turns what it has so far into a report.
#[tauri::command]
pub async fn perf_stop_recording(state: State<'_, Shared>, keep: bool) -> Res<()> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let taken = {
            let mut d = shared.perf.lock();
            d.rec.take()
        };
        if let Some(r) = taken {
            if keep && r.samples.len() >= findings::MIN_SAMPLES {
                let startup = shared.perf.lock().startup();
                let enabled = startup.iter().filter(|i| i.enabled).count();
                let cx = Context::now(enabled);
                let rep = Arc::new(build_report(r, &cx));
                shared.perf.lock().report = Some(rep);
            }
        }
        Ok(())
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub fn perf_clear_report(state: State<'_, Shared>) -> Res<()> {
    state.perf.lock().report = None;
    Ok(())
}

#[tauri::command]
pub async fn perf_startup(state: State<'_, Shared>) -> Res<Arc<Vec<StartupItem>>> {
    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || Ok(shared.perf.lock().startup())).await.map_err(err)?
}

/// Opens one of a few Windows Settings pages, by the names findings use.
#[tauri::command]
pub fn open_settings(page: String) -> Res<()> {
    let uri = match page.as_str() {
        "startupapps" => "ms-settings:startupapps",
        "powersleep" => "ms-settings:powersleep",
        "defaultapps" => "ms-settings:defaultapps",
        _ => return Err("Unknown settings page".into()),
    };
    std::process::Command::new("explorer.exe").arg(uri).spawn().map_err(err)?;
    Ok(())
}
