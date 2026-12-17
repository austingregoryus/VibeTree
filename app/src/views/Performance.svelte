<script>
  import Icon from '../lib/Icon.svelte';
  import { api, bytes, plural, errText, duration } from '../lib/api.js';
  import { app, toast, startScan } from '../lib/state.svelte.js';
  import { modal } from '../lib/a11y.js';

  let poll = $state(null);
  let error = $state('');
  let mode = $state('live'); // live | report
  let sort = $state({ key: 'cpu', dir: -1 });
  let q = $state('');
  let showAll = $state(false);
  let hover = $state(null); // the finding whose apps are highlighted in the table
  let startup = $state(null); // the startup list while its dialog is open
  let busy = $state(false); // a record or stop call is in flight
  let seenReport = 0;

  // Poll once a second while this view shows. The sampler stops by itself a few seconds after
  // the polls stop, unless a recording is running.
  $effect(() => {
    if (app.view !== 'perf') return;
    let dead = false;
    let t;
    const tick = async () => {
      try {
        const p = await api.perfPoll();
        if (dead) return;
        // A recording that just finished opens its report.
        if (poll?.recording && !p.recording && p.report && p.report.started !== seenReport) mode = 'report';
        if (p.report) seenReport = p.report.started;
        poll = p;
        error = '';
      } catch (e) {
        if (!dead) error = errText(e);
      }
      if (!dead) t = setTimeout(tick, 1000);
    };
    tick();
    return () => {
      dead = true;
      clearTimeout(t);
    };
  });

  const s = $derived(poll?.sample);
  const report = $derived(poll?.report);
  const inReport = $derived(mode === 'report' && !!report);
  const findings = $derived((inReport ? report.findings : poll?.findings) ?? []);
  const source = $derived((inReport ? report.apps : s?.apps) ?? []);

  const RANK = { bad: 0, warn: 1, info: 2 };
  // Worst severity of any finding that names each app, for the markers in the table.
  const flagged = $derived.by(() => {
    const m = new Map();
    for (const f of findings) for (const k of f.apps) if (!m.has(k) || RANK[f.severity] < RANK[m.get(k)]) m.set(k, f.severity);
    return m;
  });
  // Only while that finding is still listed; live findings come and go under the pointer.
  const lit = $derived(new Set(findings.some((f) => f.id === hover?.id) ? hover.apps : []));

  const sorted = $derived.by(() => {
    const text = q.trim().toLowerCase();
    const out = source.filter((a) => !text || a.name.toLowerCase().includes(text) || a.exe.toLowerCase().includes(text));
    const k = sort.key;
    out.sort((x, y) => (k === 'name' ? x.name.localeCompare(y.name) : x[k] - y[k]) * sort.dir);
    return out;
  });
  const LIMIT = 40;
  const shown = $derived(showAll || q ? sorted : sorted.slice(0, LIMIT));

  function sortBy(k) {
    sort = sort.key === k ? { key: k, dir: -sort.dir } : { key: k, dir: k === 'name' ? 1 : -1 };
  }

  // ---------- gauges ----------

  const memUsed = $derived(s ? s.mem_total - s.mem_avail : 0);
  const memPct = $derived(s?.mem_total ? (memUsed / s.mem_total) * 100 : 0);
  const tone = (v, warn, bad) => (v >= bad ? 'bad' : v >= warn ? 'warn' : '');
  const pctText = (v) => (v == null ? '—' : `${Math.round(v)}%`);

  /** Path for a 0–100 sparkline over the history. Each reading stays at its own time, and a
   *  missing one breaks the line instead of pulling the later points back. */
  function line(vals) {
    const step = 100 / (vals.length - 1 || 1);
    let d = '';
    let pen = 'M';
    vals.forEach((x, i) => {
      if (x == null) return void (pen = 'M');
      d += `${pen}${(i * step).toFixed(1)},${(30 - (Math.min(100, x) / 100) * 28 - 1).toFixed(1)}`;
      pen = 'L';
    });
    return d;
  }

  function upFor(secs) {
    const d = Math.floor(secs / 86400);
    const h = Math.floor((secs % 86400) / 3600);
    if (d) return `${d} ${d === 1 ? 'day' : 'days'}${h ? ` ${h} h` : ''}`;
    const m = Math.floor((secs % 3600) / 60);
    return h ? `${h} h ${m} min` : `${m} min`;
  }

  const powerText = $derived(
    !poll ? '' : poll.power.battery_saver ? 'Battery saver on' : poll.power.saver_plan ? 'Power saver plan' : poll.power.on_battery ? 'On battery' : 'Plugged in',
  );

  const clock = (ms) => new Date(ms).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });

  // ---------- recording ----------

  async function record() {
    busy = true;
    try {
      await api.perfRecord(120);
      poll = await api.perfPoll();
    } catch (e) {
      toast(errText(e), 'bad');
    } finally {
      busy = false;
    }
  }

  async function stop(keep) {
    busy = true;
    try {
      await api.perfStopRecording(keep);
      const before = seenReport;
      poll = await api.perfPoll();
      if (poll.report) seenReport = poll.report.started;
      if (keep && poll.report && poll.report.started !== before) mode = 'report';
      else if (keep) toast('Too short to analyze. Record at least 10 seconds.', 'warn');
    } catch (e) {
      toast(errText(e), 'bad');
    } finally {
      busy = false;
    }
  }

  // ---------- actions ----------

  async function act(a) {
    try {
      if (a.kind === 'settings') await api.openSettings(a.page);
      else if (a.kind === 'scan') {
        if (app.scanning) return toast('A scan is already running.', 'warn');
        app.view = 'disk';
        startScan(`${a.drive}\\`, false);
      }
    } catch (e) {
      toast(errText(e), 'bad');
    }
  }

  async function openStartup() {
    try {
      startup = await api.perfStartup();
    } catch (e) {
      toast(errText(e), 'bad');
    }
  }
</script>

<div class="perf">
  <section class="main">
    <header class="mh">
      <div class="title">
        <h2>Speed</h2>
        <span class="muted">{s ? `${plural(s.procs, 'process', 'processes')} · updates every second` : 'Starting…'}</span>
      </div>
      {#if poll?.recording}
        <div class="rec" role="status">
          <span class="dot" aria-hidden="true"></span>
          <span>Recording <b class="num">{duration(poll.recording.elapsed * 1000)}</b> of {duration(poll.recording.total * 1000)}</span>
          <span class="bar" aria-hidden="true"><i style="width:{(poll.recording.elapsed / poll.recording.total) * 100}%"></i></span>
        </div>
        <button class="btn" disabled={busy} onclick={() => stop(true)}><Icon name="stop" size={14} />Stop and analyze</button>
        <button class="btn subtle" disabled={busy} onclick={() => stop(false)}>Cancel</button>
      {:else}
        <button class="btn primary" disabled={busy || !poll} onclick={record} title="Samples everything for two minutes, then reports what stood out. Start it while the PC feels slow."><Icon name="clock" size={15} />Record a slowdown</button>
      {/if}
    </header>

    {#if error}
      <p class="note bad" role="alert"><Icon name="warn" size={15} />{error}</p>
    {/if}

    <div class="gauges">
      <div class="g {tone(s?.cpu ?? 0, 60, 85)}">
        <span class="gl"><Icon name="bolt" size={14} />Processor</span>
        <b class="gv num">{pctText(s?.cpu)}</b>
        <span class="gs muted">{s ? `${s.cores} cores` : ''}{s?.cpu_perf != null ? ` · ${Math.round(s.cpu_perf)}% of rated speed` : ''}</span>
        {#if poll}<svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" aria-hidden="true"><path d={line(poll.history.map((h) => h.cpu))} /></svg>{/if}
      </div>
      <div class="g {tone(memPct, 80, 90)}">
        <span class="gl"><Icon name="layers" size={14} />Memory</span>
        <b class="gv num">{s ? pctText(memPct) : '—'}</b>
        <span class="gs muted">{s ? `${bytes(memUsed)} of ${bytes(s.mem_total)} in use` : ''}</span>
        <span class="gs muted" title="Memory apps have reserved, in RAM and the page file together. Apps fail to start when this reaches the limit.">{s ? `Committed ${bytes(s.commit)} of ${bytes(s.commit_limit)}` : ''}</span>
        {#if poll}<svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" aria-hidden="true"><path d={line(poll.history.map((h) => h.mem))} /></svg>{/if}
      </div>
      <div class="g {tone(s?.disk_busy ?? 0, 70, 90)}">
        <span class="gl"><Icon name="disk" size={14} />Disk</span>
        <b class="gv num">{pctText(s?.disk_busy)}</b>
        <span class="gs muted">{s?.disk ? `Busy time of ${s.disk}, the busiest disk` : s ? 'Disk counters unavailable' : ''}</span>
        {#if s?.pages_in != null}<span class="gs muted" title="Memory Windows read back from the disk because it had been paged out">Paging {bytes(s.pages_in * 4096)}/s</span>{/if}
        {#if poll}<svg class="spark" viewBox="0 0 100 30" preserveAspectRatio="none" aria-hidden="true"><path d={line(poll.history.map((h) => h.disk))} /></svg>{/if}
      </div>
      <div class="g">
        <span class="gl"><Icon name="info" size={14} />Windows</span>
        <b class="gv">{poll ? upFor(poll.uptime_secs) : '—'}</b>
        <span class="gs muted">since the last restart</span>
        {#if poll}
          <button class="gs link" onclick={openStartup}>{poll.startup_enabled} of {poll.startup_total} start with Windows</button>
          <span class="gs muted">{powerText}</span>
        {/if}
      </div>
    </div>

    <div class="th">
      <div class="seg" role="tablist" aria-label="Readings">
        <button role="tab" aria-selected={!inReport} class:on={!inReport} onclick={() => (mode = 'live')}>Right now</button>
        <button role="tab" aria-selected={inReport} class:on={inReport} disabled={!report} onclick={() => (mode = 'report')} title={report ? '' : 'Record a slowdown to see averages here'}>
          {report ? `Recording at ${clock(report.started)}` : 'Recording'}
        </button>
      </div>
      <span class="muted small">{inReport ? `Averages over ${duration(report.seconds * 1000)}` : 'Grouped by app'}</span>
      <span class="spacer"></span>
      <div class="search">
        <Icon name="search" size={14} />
        <input bind:value={q} placeholder="Filter apps" aria-label="Filter apps" spellcheck="false" />
      </div>
    </div>

    <div class="table" role="table" aria-label="Apps by resource use">
      <div class="thead" role="row">
        {#each [['name', 'App'], ['cpu', 'Processor'], ['mem', 'Memory'], ['io', 'Disk & network']] as [k, label]}
          <span role="columnheader" aria-sort={sort.key === k ? (sort.dir < 0 ? 'descending' : 'ascending') : 'none'}>
            <button class="sort" class:r={k !== 'name'} onclick={() => sortBy(k)} title={k === 'io' ? 'Bytes read and written per second, to disk and network together' : k === 'mem' ? 'Private memory in RAM, as Task Manager shows it' : ''}>
              {label}{#if sort.key === k}<Icon name={sort.dir < 0 ? 'chevD' : 'up'} size={11} />{/if}
            </button>
          </span>
        {/each}
      </div>
      <div class="rows">
        {#if !poll && !error}
          <p class="empty muted">Reading processes…</p>
        {:else if !source.length && poll}
          <p class="empty muted">First readings arrive in a second.</p>
        {/if}
        {#each shown as a (a.key)}
          {@const flag = flagged.get(a.key)}
          <div class="row" class:lit={lit.has(a.key)} role="row">
            <span class="nm" role="cell" title={a.path ?? a.exe}>
              <i class="mark {flag ?? ''}" aria-label={flag ? `Named in a ${flag === 'bad' ? 'serious ' : ''}finding` : undefined}></i>
              <span class="nt"><b>{a.name}</b><span class="muted">{a.exe}{a.procs > 1 ? ` · ${a.procs} processes` : ''}</span></span>
            </span>
            <span class="num r" role="cell">
              <span class="meter" aria-hidden="true"><i style="width:{Math.min(100, a.cpu)}%"></i></span>
              {a.cpu < 0.05 ? '0%' : a.cpu < 10 ? `${a.cpu.toFixed(1)}%` : `${Math.round(a.cpu)}%`}
            </span>
            <span class="num r" role="cell">{bytes(a.mem)}</span>
            <span class="num r" role="cell">{a.io < 1024 ? '—' : `${bytes(a.io)}/s`}</span>
          </div>
        {/each}
        {#if !showAll && !q && sorted.length > LIMIT}
          <button class="more" onclick={() => (showAll = true)}>Show all {sorted.length} apps</button>
        {/if}
        <p class="foot muted small">Read-only. VibeTree never ends a process or changes a setting from here.</p>
      </div>
    </div>
  </section>

  <aside class="side" aria-labelledby="f-title">
    <header class="fh">
      <h3 id="f-title">What stands out</h3>
      {#if inReport}
        <span class="muted small">In the {duration(report.seconds * 1000)} recorded at {clock(report.started)}</span>
        <button class="btn subtle small" onclick={() => (mode = 'live')}>Back to live</button>
      {:else}
        <span class="muted small">Over the last minute</span>
        {#if report}<button class="btn subtle small" onclick={() => (mode = 'report')}>Show recording</button>{/if}
      {/if}
    </header>

    {#if poll && !inReport && poll.window < poll.min_window}
      <p class="note"><Icon name="clock" size={15} /><span>Watching. Findings about apps start after {poll.min_window} seconds of readings.</span></p>
    {/if}

    <div class="flist">
      {#each findings as f (f.id)}
        <article class="f {f.severity}" onmouseenter={() => (hover = f)} onmouseleave={() => (hover = null)} onfocusin={() => (hover = f)} onfocusout={() => (hover = null)}>
          <div class="ft">
            <Icon name={f.severity === 'info' ? 'info' : 'warn'} size={16} />
            <b>{f.title}</b>
          </div>
          {#if f.temporary}<span class="badge">Usually temporary</span>{/if}
          <p>{f.detail}</p>
          <p class="muted">{f.advice}</p>
          {#if f.action}
            <button class="btn small" onclick={() => act(f.action)}>
              {#if f.action.kind === 'scan'}<Icon name="disk" size={14} />Scan {f.action.drive}{:else}<Icon name="open" size={14} />{f.action.label}{/if}
            </button>
          {/if}
        </article>
      {:else}
        {#if poll && (inReport || poll.window >= poll.min_window)}
          <div class="clear">
            <Icon name="check" size={20} />
            <b>Nothing stands out</b>
            <p class="muted">The processor, memory and disk look fine {inReport ? 'in this recording' : 'over the last minute'}. If the PC feels slow at a certain moment, record a slowdown while it happens.</p>
          </div>
        {/if}
      {/each}
    </div>
  </aside>
</div>

{#if startup}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="su-title" use:modal={{ onclose: () => (startup = null), outside: true }}>
      <h2 id="su-title">Starts with Windows</h2>
      <p class="muted">{startup.filter((i) => i.enabled).length} of {startup.length} are turned on. From the Run keys and Startup folders; scheduled tasks and services aren't listed.</p>
      <div class="su">
        {#each startup as i}
          <div class="sui">
            <span class="badge {i.enabled ? 'accent' : ''}">{i.enabled ? 'On' : 'Off'}</span>
            <span class="nt"><b>{i.name}</b><span class="muted">{i.location}</span></span>
            <code title={i.command}>{i.command}</code>
          </div>
        {:else}
          <p class="muted">Nothing found.</p>
        {/each}
      </div>
      <div class="dlg-actions">
        <button class="btn" onclick={() => act({ kind: 'settings', page: 'startupapps' })}><Icon name="open" size={14} />Change in Settings</button>
        <button class="btn primary" data-autofocus onclick={() => (startup = null)}>Close</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .perf {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr) 340px;
    height: 100%;
  }
  @media (max-width: 1240px) {
    .perf {
      grid-template-columns: minmax(0, 1fr) 290px;
    }
  }
  .main {
    container-type: inline-size;
    display: grid;
    grid-template-rows: auto auto auto auto 1fr;
    min-height: 0;
  }
  .mh {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 16px 16px 10px;
  }
  .title {
    flex: 1;
    display: flex;
    align-items: baseline;
    gap: 12px;
    min-width: 0;
  }
  h2 {
    margin: 0;
    font: 600 20px/28px var(--display);
  }
  .rec {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 12px;
    color: var(--text2);
  }
  .rec .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--bad);
    animation: pulse 1.2s ease-in-out infinite;
  }
  @media (prefers-reduced-motion: reduce) {
    .rec .dot {
      animation: none;
    }
  }
  @keyframes pulse {
    50% {
      opacity: 0.35;
    }
  }
  .rec .bar {
    width: 80px;
    height: 4px;
    border-radius: 2px;
    background: var(--sel);
    overflow: hidden;
  }
  .rec .bar i {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .note {
    margin: 0 16px 10px;
    display: flex;
    gap: 10px;
    padding: 10px 12px;
    border-radius: 6px;
    background: var(--layer2);
    color: var(--text2);
    font-size: 12px;
    align-items: flex-start;
  }
  .note :global(svg) {
    color: var(--accent);
    flex: none;
    margin-top: 1px;
  }
  .note.bad,
  .note.bad :global(svg) {
    color: var(--bad);
  }
  .gauges {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 8px;
    padding: 0 16px 14px;
  }
  @container (max-width: 720px) {
    .gauges {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
  .g {
    position: relative;
    display: grid;
    align-content: start;
    gap: 2px;
    min-height: 118px;
    padding: 12px 12px 34px;
    border-radius: 8px;
    background: var(--layer);
    border: 1px solid var(--stroke);
    overflow: hidden;
    --tone: var(--accent);
  }
  .g.warn {
    --tone: var(--warn);
  }
  .g.bad {
    --tone: var(--bad);
  }
  .gl {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--text2);
  }
  .gl :global(svg) {
    color: var(--tone);
  }
  .gv {
    font: 600 26px/34px var(--display);
    color: var(--text);
  }
  .g.warn .gv,
  .g.bad .gv {
    color: var(--tone);
  }
  .gv.num {
    font-family: var(--display);
    font-size: 26px;
  }
  .gs {
    font-size: 11px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .link {
    justify-self: start;
    max-width: 100%;
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--accent);
    text-align: left;
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
  .spark {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    width: 100%;
    height: 30px;
  }
  .spark path {
    fill: none;
    stroke: var(--tone);
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
    opacity: 0.8;
  }
  .th {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 0 16px 10px;
  }
  .spacer {
    flex: 1;
  }
  .small {
    font-size: 12px;
  }
  .seg {
    display: flex;
    padding: 2px;
    border-radius: 6px;
    background: var(--layer);
    border: 1px solid var(--stroke);
  }
  .seg button {
    height: 26px;
    padding: 0 12px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--text2);
    font-size: 12px;
  }
  .seg button.on {
    background: var(--raised);
    color: var(--text);
    box-shadow: 0 0 0 1px var(--stroke2);
  }
  .seg button:disabled {
    opacity: 0.45;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 200px;
    height: 30px;
    padding: 0 10px;
    border-radius: 4px;
    border: 1px solid var(--stroke2);
    background: var(--raised);
    color: var(--text3);
  }
  .search:focus-within {
    border-bottom: 2px solid var(--accent);
  }
  .search input {
    flex: 1;
    border: 0;
    outline: none;
    background: transparent;
    min-width: 0;
  }
  .table {
    display: grid;
    grid-template-rows: 32px 1fr;
    min-height: 0;
  }
  .thead,
  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 130px 96px 120px;
    gap: 0 12px;
    align-items: center;
    padding: 0 16px 0 10px;
  }
  @container (max-width: 560px) {
    .thead,
    .row {
      grid-template-columns: minmax(0, 1fr) 100px 84px;
    }
    .thead > :nth-child(4),
    .row > :nth-child(4) {
      display: none;
    }
    .meter {
      display: none !important;
    }
  }
  .thead {
    font-size: 12px;
    color: var(--text3);
    border-top: 1px solid var(--stroke);
    border-bottom: 1px solid var(--stroke);
  }
  .sort {
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    border: 0;
    background: transparent;
    color: var(--text3);
    padding: 0;
    font-size: 12px;
    height: 100%;
  }
  .sort:hover {
    color: var(--text);
  }
  .sort.r {
    justify-content: flex-end;
  }
  .rows {
    overflow: auto;
    padding: 4px 4px 24px;
  }
  .row {
    height: 44px;
    border-radius: 4px;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.lit {
    background: var(--accent-soft);
  }
  .nm {
    display: flex;
    gap: 10px;
    align-items: center;
    min-width: 0;
  }
  .mark {
    flex: none;
    width: 4px;
    height: 26px;
    border-radius: 2px;
  }
  .mark.bad {
    background: var(--bad);
  }
  .mark.warn {
    background: var(--warn);
  }
  .mark.info {
    background: var(--text3);
  }
  .nt {
    display: grid;
    min-width: 0;
  }
  .nt b {
    font-weight: 600;
  }
  .nt b,
  .nt span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .nt span {
    font-size: 12px;
  }
  .r {
    text-align: right;
  }
  .num.r {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }
  .meter {
    width: 44px;
    height: 4px;
    border-radius: 2px;
    background: var(--sel);
    overflow: hidden;
  }
  .meter i {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .empty {
    padding: 24px 12px;
  }
  .more {
    display: block;
    margin: 6px auto;
    padding: 6px 14px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--accent);
    font-size: 12px;
  }
  .more:hover {
    background: var(--hover);
  }
  .foot {
    padding: 8px 12px 0;
    margin: 0;
  }
  .bad {
    color: var(--bad);
  }

  .side {
    display: grid;
    grid-template-rows: auto auto 1fr;
    min-height: 0;
    border-left: 1px solid var(--stroke);
    background: var(--layer);
  }
  .fh {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 10px;
    padding: 18px 16px 12px;
  }
  .fh h3 {
    margin: 0;
    width: 100%;
    font: 600 15px/22px var(--display);
  }
  .fh .btn {
    margin-left: auto;
  }
  .flist {
    overflow: auto;
    display: grid;
    align-content: start;
    gap: 8px;
    padding: 0 12px 16px;
  }
  .f {
    display: grid;
    gap: 6px;
    padding: 12px 12px 12px 14px;
    border-radius: 6px;
    background: var(--raised);
    border: 1px solid var(--stroke);
    border-left: 3px solid var(--tone);
    --tone: var(--text3);
  }
  .f.bad {
    --tone: var(--bad);
  }
  .f.warn {
    --tone: var(--warn);
  }
  .ft {
    display: flex;
    gap: 8px;
    align-items: flex-start;
  }
  .ft :global(svg) {
    color: var(--tone);
    margin-top: 2px;
  }
  .ft b {
    font-weight: 600;
    line-height: 20px;
  }
  .f p {
    margin: 0;
    font-size: 12px;
    line-height: 17px;
  }
  .f .badge {
    justify-self: start;
  }
  .f .btn {
    justify-self: start;
    margin-top: 2px;
  }
  .clear {
    display: grid;
    justify-items: start;
    gap: 6px;
    padding: 14px;
    color: var(--text2);
  }
  .clear :global(svg) {
    color: var(--good);
  }
  .clear p {
    margin: 0;
    font-size: 12px;
  }

  .scrim {
    position: absolute;
    inset: 0;
    background: rgba(0, 0, 0, 0.4);
    display: grid;
    place-items: center;
    z-index: 40;
  }
  .dialog {
    width: min(640px, calc(100% - 32px));
    max-height: calc(100% - 64px);
    overflow: auto;
    padding: 24px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    display: grid;
    gap: 14px;
  }
  .dialog p {
    margin: 0;
    font-size: 12px;
  }
  .su {
    display: grid;
    gap: 2px;
    max-height: 360px;
    overflow: auto;
  }
  .sui {
    display: grid;
    grid-template-columns: 36px minmax(120px, 0.8fr) minmax(0, 1.2fr);
    gap: 10px;
    align-items: center;
    padding: 6px 4px;
    border-bottom: 1px solid var(--stroke);
  }
  .sui code {
    font: 11px var(--mono);
    color: var(--text3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dlg-actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
