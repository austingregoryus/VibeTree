<script>
  import Responsibility from './lib/Responsibility.svelte';
  import FirstRun from './lib/FirstRun.svelte';
  import { onMount } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import Icon from './lib/Icon.svelte';
  import { api, inTauri, bytes, count, duration, errText } from './lib/api.js';
  import { app, toast, stagedList, normPath, refreshTreeAfterDelete } from './lib/state.svelte.js';
  import { modal, modalOpen, saveFocus } from './lib/a11y.js';
  import Disk from './views/Disk.svelte';
  import Cleanup from './views/Cleanup.svelte';
  import Apps from './views/Apps.svelte';
  import Performance from './views/Performance.svelte';

  const win = inTauri ? getCurrentWindow() : null;
  let maximized = $state(false);
  let visited = $state({ disk: true });
  $effect(() => {
    visited[app.view] = true;
  });

  onMount(async () => {
    app.env = await api.environment();
    const cur = await api.current().catch(() => null);
    if (cur) app.summary = cur;
    if (win) {
      maximized = await win.isMaximized();
      win.onResized(async () => (maximized = await win.isMaximized()));
    }
  });

  // ---------- command bar ----------
  let q = $state('');
  let results = $state([]);
  let cmdOpen = $state(false);
  let cmdIndex = $state(0);
  let cmdInput;
  let searchSeq = 0;

  $effect(() => {
    const text = q.trim();
    const seq = ++searchSeq;
    if (!text || !app.summary) {
      results = [];
      return;
    }
    const t = setTimeout(async () => {
      const r = await api.search(text, 40).catch(() => []);
      if (seq === searchSeq) {
        results = r;
        cmdIndex = 0;
      }
    }, 120);
    return () => clearTimeout(t);
  });

  // Focus goes back to where Ctrl K was pressed when the bar closes.
  let cmdReturn = null;
  function closeCmd() {
    cmdOpen = false;
    const back = cmdReturn;
    cmdReturn = null;
    cmdInput?.blur();
    back?.();
  }

  function pick(r) {
    const [n] = r;
    app.view = 'disk';
    app.focus = n.dir ? n.id : (n.parent ?? 0);
    app.selected = n.id;
    q = '';
    closeCmd();
  }

  function onKey(e) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (!app.summary || modalOpen()) return;
      if (document.activeElement !== cmdInput) cmdReturn = saveFocus();
      cmdInput?.focus();
      cmdOpen = true;
    }
  }

  const cmdShown = $derived(cmdOpen && !!q);
  // Keep the highlighted result in view as the arrow keys walk the list.
  $effect(() => {
    if (cmdShown && results.length) document.getElementById(`cmd-opt-${cmdIndex}`)?.scrollIntoView({ block: 'nearest' });
  });

  function cmdKey(e) {
    if (e.key === 'ArrowDown') (cmdIndex = Math.min(cmdIndex + 1, results.length - 1)), e.preventDefault();
    else if (e.key === 'ArrowUp') (cmdIndex = Math.max(cmdIndex - 1, 0)), e.preventDefault();
    else if (e.key === 'Enter' && results[cmdIndex]) pick(results[cmdIndex]);
    else if (e.key === 'Escape') closeCmd();
  }

  // ---------- reclaim tray ----------
  let trayOpen = $state(false);
  let recycling = $state(false);
  const staged = $derived(stagedList());
  const stagedBytes = $derived(staged.reduce((s, x) => s + x.alloc, 0));
  const trayBytes = $derived(stagedBytes + app.cleanupStaged.bytes + app.appsStaged.bytes);
  const trayCount = $derived(staged.length + app.cleanupStaged.count + app.appsStaged.count);

  // What the last move did, shown in the tray so failed paths aren't reduced to a count.
  let report = $state(null); // { moved, freed, failed: [path], error }
  let confirmRecycle = $state(false);
  const failedSet = $derived(new Set((report?.failed ?? []).map(normPath)));
  const bypassItems = $derived(staged.filter((s) => (s.path ?? '').startsWith('\\\\')));
  $effect(() => {
    void app.treeId; // a new scan makes the old report meaningless; a refresh after delete must not clear it
    report = null;
    confirmRecycle = false;
  });
  $effect(() => {
    if (!staged.length || !trayOpen) confirmRecycle = false;
  });

  function clearStaged() {
    app.staged = {};
    confirmRecycle = false;
  }

  async function recycleStaged() {
    if (recycling || app.scanning || !staged.length) return;
    recycling = true;
    confirmRecycle = false;
    try {
      const r = await api.recycle(staged.map((s) => ({ id: s.id, path: s.path })));
      const removed = r.removed ?? [];
      for (const id of removed) delete app.staged[id];
      if (app.selected != null && removed.includes(app.selected)) app.selected = null;
      report = { moved: removed.length, freed: r.freed ?? 0, failed: r.failed ?? [], error: r.error ?? null };
      const moved = `Moved ${removed.length} ${removed.length === 1 ? 'item' : 'items'} to the Recycle Bin`;
      const openBin = removed.length ? { label: 'Open Recycle Bin', onclick: () => api.openRecycleBin().catch(() => {}) } : null;
      if (r.error) toast(`${moved}. ${r.error}`, 'warn', 8000, openBin);
      else if (report.failed.length) toast(`${moved}. ${report.failed.length} couldn't be moved.`, 'warn', 8000, openBin);
      else toast(`${moved} · ${bytes(r.freed)}`, 'good', 4200, openBin);
      if (!Object.keys(app.staged).length && !report.failed.length && !report.error && !app.cleanupStaged.count && !app.appsStaged.count) trayOpen = false;
    } catch (e) {
      report = { moved: 0, freed: 0, failed: [], error: errText(e) };
      toast(errText(e), 'bad');
    } finally {
      recycling = false;
      await refreshTreeAfterDelete();
    }
  }

  const meta = $derived(app.summary?.meta);
  const used =$derived(meta && meta.volume_total ? meta.volume_total - meta.volume_free : 0);
  // Coverage only means something when the whole drive was scanned.
  const wholeDrive = $derived(!!meta && /^[A-Za-z]:\\?$/.test(meta.root_path));
</script>

<svelte:window onkeydown={onKey} />

<div class="shell">
  <header class="titlebar" data-tauri-drag-region>
    <div class="brand" data-tauri-drag-region>
      <svg width="18" height="18" viewBox="0 0 20 20" aria-hidden="true"
        ><rect x="2" y="2" width="9" height="16" rx="1.5" fill="var(--accent)" /><rect x="12" y="2" width="6" height="9" rx="1.5" fill="#CFAE6E" /><rect x="12" y="12" width="6" height="6" rx="1.5" fill="#72B2A4" /></svg
      >
      <span data-tauri-drag-region>VibeTree</span>
    </div>

    {#if app.summary}
      <button class="target" title="Scan again" onclick={() => (app.view = 'disk')}>
        <Icon name={meta.root_path.startsWith('\\\\') ? 'network' : 'disk'} size={14} />
        <span>{meta.root_path}</span>
        <span class="muted">{bytes(app.summary.root.alloc)}</span>
      </button>
    {/if}

    <div class="cmd" class:open={cmdShown}>
      <Icon name="search" size={14} />
      <input
        bind:this={cmdInput}
        bind:value={q}
        onfocus={() => (cmdOpen = true)}
        onblur={() => setTimeout(() => (cmdOpen = false), 150)}
        onkeydown={cmdKey}
        role="combobox"
        aria-expanded={cmdShown}
        aria-controls="cmd-list"
        aria-autocomplete="list"
        aria-activedescendant={cmdShown && results[cmdIndex] ? `cmd-opt-${cmdIndex}` : undefined}
        placeholder={app.summary ? 'Find files and folders' : 'Scan a drive to search it'}
        disabled={!app.summary}
        spellcheck="false"
        aria-label="Find files and folders"
      />
      <kbd>Ctrl K</kbd>
      {#if cmdShown}
        <div class="results" id="cmd-list" role="listbox" aria-label="Matches">
          {#each results as r, i (r[0].id)}
            <button id="cmd-opt-{i}" class="res" class:on={i === cmdIndex} role="option" tabindex="-1" aria-selected={i === cmdIndex} onmousedown={() => pick(r)} onmouseenter={() => (cmdIndex = i)}>
              <Icon name={r[0].dir ? 'folder' : 'file'} size={14} />
              <span class="rn">{r[0].name}</span>
              <span class="rp muted">{r[1]}</span>
              <span class="num muted">{bytes(r[0].alloc)}</span>
            </button>
          {:else}
            <div class="empty muted" role="status">No names contain “{q}”</div>
          {/each}
        </div>
      {/if}
    </div>

    <div class="spacer" data-tauri-drag-region></div>

    <div class="tray-wrap">
      <button class="tray" class:has={trayCount > 0} onclick={() => (trayOpen = !trayOpen)} aria-expanded={trayOpen} aria-haspopup="dialog" aria-controls="tray-pop">
        <Icon name="tray" size={15} />
        {#if trayCount}
          <span>Reclaim <b class="num">{bytes(trayBytes)}</b></span>
        {:else}
          <span>Reclaim</span>
        {/if}
      </button>
      {#if trayOpen}
        <div id="tray-pop" class="tray-pop" role="dialog" aria-modal="true" aria-label="Reclaim tray" use:modal={{ onclose: () => (trayOpen = false), canClose: () => !recycling, outside: true }}>
          <div class="tp-head">
            <b>Reclaim tray</b>
            <span class="muted">{trayCount ? `${bytes(trayBytes)} staged` : 'Nothing staged yet'}</span>
          </div>
          {#if staged.length}
            <div class="tp-group">
              <div class="tp-title">
                <span>Files and folders</span>
                <span class="tp-actions">
                  <span class="num muted">{bytes(stagedBytes)}</span>
                  <button class="link" disabled={recycling} onclick={clearStaged}>Clear all</button>
                </span>
              </div>
              <div class="tp-list">
                {#each staged as s (s.id)}
                  {@const failed = failedSet.has(normPath(s.path ?? ''))}
                  <div class="tp-row" class:failed>
                    <Icon name={s.dir ? 'folder' : 'file'} size={14} />
                    <span class="tp-name" title={failed ? `Couldn't be moved: ${s.path}` : s.path}>{s.name}</span>
                    <span class="num muted">{bytes(s.alloc)}</span>
                    <button class="x" aria-label="Unstage {s.name}" onclick={() => delete app.staged[s.id]}><Icon name="close" size={12} /></button>
                  </div>
                {/each}
              </div>
              {#if confirmRecycle}
                <div class="tp-confirm" role="alert">
                  <p>
                    Move <b>{staged.length} {staged.length === 1 ? 'item' : 'items'}</b> (<span class="num">{bytes(stagedBytes)}</span>) to the Recycle Bin?
                  </p>
                  {#if bypassItems.length}
                    <p class="warn">{bypassItems.length} {bypassItems.length === 1 ? 'item is' : 'items are'} on a network share and will be deleted permanently.</p>
                  {/if}
                  <Responsibility />
                  <div class="tp-confirm-btns">
                    <button class="btn subtle" disabled={recycling} onclick={() => (confirmRecycle = false)}>Cancel</button>
                    <button class="btn primary" disabled={recycling || !!app.scanning} onclick={recycleStaged}>
                      <Icon name="trash" size={14} />{recycling ? 'Moving…' : 'Confirm move'}
                    </button>
                  </div>
                </div>
              {:else}
                <button class="btn primary full" disabled={recycling || !!app.scanning} onclick={() => (confirmRecycle = true)}>
                  <Icon name="trash" size={15} />{recycling ? 'Moving…' : `Move ${staged.length} to Recycle Bin`}
                </button>
              {/if}
            </div>
          {/if}
          {#if report && (report.failed.length || report.error)}
            <div class="tp-report" role="alert">
              <div class="tp-title">
                <b>{report.moved ? `Moved ${report.moved}, then stopped` : 'Nothing was moved'}</b>
                <button class="x" aria-label="Dismiss" onclick={() => (report = null)}><Icon name="close" size={12} /></button>
              </div>
              {#if report.error}<p>{report.error}</p>{/if}
              {#if report.failed.length}
                <p class="muted">{report.failed.length} couldn't be moved and {report.failed.length === 1 ? 'is' : 'are'} still staged:</p>
                <ul class="tp-failed">
                  {#each report.failed as f}<li class="num" title={f}>{f}</li>{/each}
                </ul>
              {/if}
            </div>
          {/if}
          {#if app.cleanupStaged.count}
            <button class="tp-link" onclick={() => ((app.view = 'cleanup'), (trayOpen = false))}>
              <Icon name="broom" size={15} /><span>{app.cleanupStaged.count} cleanup items</span><span class="num muted">{bytes(app.cleanupStaged.bytes)}</span><Icon name="chevR" size={14} />
            </button>
          {/if}
          {#if app.appsStaged.count}
            <button class="tp-link" onclick={() => ((app.view = 'apps'), (trayOpen = false))}>
              <Icon name="apps" size={15} /><span>{app.appsStaged.count} apps to uninstall</span><span class="num muted">{bytes(app.appsStaged.bytes)}</span><Icon name="chevR" size={14} />
            </button>
          {/if}
          {#if !trayCount}
            <p class="muted tp-empty">Stage folders from the map, caches from Cleanup, or apps to remove. Nothing is deleted until you confirm here or in that view.</p>
          {/if}
        </div>
      {/if}
    </div>

    <div class="caption" data-inert-skip>
      <button aria-label="Minimize" onclick={() => win?.minimize()}><Icon name="min" size={14} /></button>
      <button aria-label={maximized ? 'Restore' : 'Maximize'} onclick={() => win?.toggleMaximize()}><Icon name={maximized ? 'restore' : 'max'} size={13} /></button>
      <button class="close" aria-label="Close" onclick={() => win?.close()}><Icon name="close" size={14} /></button>
    </div>
  </header>

  <nav class="rail" aria-label="Views">
    {#each [['disk', 'disk', 'Disk'], ['cleanup', 'broom', 'Cleanup'], ['apps', 'apps', 'Apps'], ['perf', 'gauge', 'Speed']] as [id, icon, label]}
      <button class:on={app.view === id} onclick={() => (app.view = id)} aria-current={app.view === id ? 'page' : undefined}>
        <Icon name={icon} size={20} />
        <span>{label}</span>
      </button>
    {/each}
  </nav>

  <main class="content">
    <div class="pane" hidden={app.view !== 'disk'}><Disk /></div>
    <!-- Views mount on first visit and stay mounted, so their scans survive switching. -->
    {#if visited.cleanup}<div class="pane" hidden={app.view !== 'cleanup'}><Cleanup /></div>{/if}
    {#if visited.apps}<div class="pane" hidden={app.view !== 'apps'}><Apps /></div>{/if}
    {#if visited.perf}<div class="pane" hidden={app.view !== 'perf'}><Performance /></div>{/if}
  </main>

  <footer class="status">
    {#if app.scanning}
      <span>Scanning {app.scanning.target}…</span>
    {:else if meta}
      <span>{meta.root_path}</span>
      <span class="sep"></span>
      <span>{meta.mode === 'mft' ? 'Fast scan' : 'Folder scan'} · {duration(meta.duration_ms)}</span>
      <span class="sep"></span>
      <span>{count(app.summary.root.files)} files</span>
      {#if meta.denied}
        <span class="sep"></span>
        <span class="warn" title="Folders Windows wouldn't let VibeTree read. A fast scan (administrator) sees everything.">{count(meta.denied)} folders unreadable</span>
      {/if}
    {:else}
      <span>No scan loaded</span>
    {/if}
    <span class="spacer"></span>
    {#if used}
      {#if wholeDrive}
        <span title="How much of the drive's used space this scan accounts for">Scan covers {Math.min(100, (app.summary.root.alloc / used) * 100).toFixed(1)}% of {bytes(used)} used</span>
        <span class="sep"></span>
      {/if}
      <span>{bytes(meta.volume_free)} free</span>
      <span class="sep"></span>
    {/if}
    <span>{app.env?.elevated ? 'Administrator' : 'Standard user'}</span>
    {#if !inTauri}<span class="sep"></span><span class="warn">Sample data (browser preview)</span>{/if}
  </footer>

  <FirstRun />

  {#if app.toast}
    <div class="toast {app.toast.kind}" role="status" data-inert-skip>
      <span>{app.toast.text}</span>
      {#if app.toast.action}
        <button class="toast-act" onclick={() => { app.toast?.action?.onclick?.(); app.toast = null; }}>{app.toast.action.label}</button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .shell {
    display: grid;
    grid-template: 48px 1fr 28px / 64px 1fr;
    grid-template-areas: 'title title' 'rail content' 'status status';
    height: 100vh;
  }
  .titlebar {
    grid-area: title;
    display: flex;
    align-items: center;
    gap: 12px;
    padding-left: 14px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 140px;
    font-size: 12px;
    color: var(--text2);
  }
  .target {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 30px;
    padding: 0 12px;
    border-radius: 15px;
    border: 1px solid var(--stroke);
    background: var(--layer);
    max-width: 280px;
  }
  .target:hover {
    background: var(--layer2);
  }
  .target span:nth-child(2) {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cmd {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    width: min(460px, 36vw);
    height: 32px;
    padding: 0 8px 0 12px;
    border-radius: 6px;
    background: var(--layer);
    border: 1px solid var(--stroke);
    color: var(--text3);
  }
  .cmd:focus-within {
    border-color: var(--stroke2);
    border-bottom: 2px solid var(--accent);
  }
  .cmd input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    outline: none;
    color: var(--text);
  }
  .cmd input::placeholder {
    color: var(--text3);
  }
  kbd {
    font: 11px var(--font);
    padding: 1px 6px;
    border-radius: 4px;
    border: 1px solid var(--stroke2);
    color: var(--text3);
  }
  .results {
    position: absolute;
    top: 38px;
    left: 0;
    right: 0;
    max-height: 420px;
    overflow: auto;
    padding: 4px;
    background: var(--raised);
    border-radius: 8px;
    box-shadow: var(--shadow);
    z-index: 50;
  }
  .res {
    display: grid;
    grid-template-columns: 16px minmax(80px, auto) minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px;
    width: 100%;
    height: 34px;
    padding: 0 10px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--text);
    text-align: left;
  }
  .res.on {
    background: var(--sel);
  }
  .rn,
  .rp {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rp {
    font-size: 12px;
  }
  .empty {
    padding: 12px;
  }
  .spacer {
    flex: 1;
    align-self: stretch;
  }
  .tray-wrap {
    position: relative;
  }
  .tray {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 30px;
    padding: 0 12px;
    border-radius: 15px;
    border: 1px solid var(--stroke);
    background: transparent;
    color: var(--text2);
  }
  .tray:hover {
    background: var(--hover);
  }
  .tray.has {
    background: var(--accent-soft);
    border-color: color-mix(in srgb, var(--accent) 40%, transparent);
    color: var(--text);
  }
  .tray b {
    font-weight: 600;
    color: var(--accent);
  }
  .tray-pop {
    position: absolute;
    right: 0;
    top: 40px;
    width: 360px;
    padding: 14px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    z-index: 60;
    display: grid;
    gap: 12px;
  }
  .tp-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }
  .tp-group {
    display: grid;
    gap: 8px;
  }
  .tp-title {
    display: flex;
    justify-content: space-between;
    font-size: 12px;
    color: var(--text2);
  }
  .tp-list {
    max-height: 220px;
    overflow: auto;
    border-radius: 6px;
    background: var(--layer2);
  }
  .tp-row {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto 24px;
    gap: 8px;
    align-items: center;
    height: 32px;
    padding: 0 6px 0 10px;
    border-bottom: 1px solid var(--stroke);
  }
  .tp-row:last-child {
    border-bottom: 0;
  }
  .tp-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .x {
    width: 24px;
    height: 24px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--text3);
    display: grid;
    place-items: center;
  }
  .x:hover {
    background: var(--hover);
    color: var(--text);
  }
  .full {
    width: 100%;
    justify-content: center;
  }
  .tp-link {
    display: grid;
    grid-template-columns: 16px 1fr auto 14px;
    gap: 10px;
    align-items: center;
    height: 40px;
    padding: 0 10px;
    border-radius: 6px;
    border: 1px solid var(--stroke);
    background: var(--layer2);
    text-align: left;
  }
  .tp-link:hover {
    background: var(--hover);
  }
  .tp-row.failed .tp-name {
    color: var(--bad);
  }
  .tp-report {
    display: grid;
    gap: 6px;
    padding: 10px;
    border-radius: 6px;
    border-left: 3px solid var(--bad);
    background: var(--layer2);
    font-size: 12px;
  }
  .tp-report p {
    margin: 0;
  }
  .tp-failed {
    margin: 0;
    padding: 0;
    list-style: none;
    max-height: 120px;
    overflow: auto;
    display: grid;
    gap: 2px;
  }
  .tp-failed li {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text2);
  }
  .tp-empty {
    margin: 0;
    font-size: 12px;
  }
  .caption {
    display: flex;
    align-self: stretch;
  }
  .caption button {
    width: 46px;
    border: 0;
    background: transparent;
    color: var(--text2);
    display: grid;
    place-items: center;
  }
  .caption button:hover {
    background: var(--hover);
  }
  .caption .close:hover {
    background: #c42b1c;
    color: #fff;
  }
  .rail {
    grid-area: rail;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding-top: 4px;
  }
  .rail button {
    position: relative;
    width: 56px;
    height: 54px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: var(--text2);
    display: grid;
    place-items: center;
    align-content: center;
    gap: 3px;
    font-size: 11px;
  }
  .rail button:hover {
    background: var(--hover);
  }
  .rail button.on {
    background: var(--sel);
    color: var(--text);
  }
  .rail button.on::before {
    content: '';
    position: absolute;
    left: 0;
    top: 18px;
    width: 3px;
    height: 18px;
    border-radius: 2px;
    background: var(--accent);
  }
  .content {
    grid-area: content;
    background: var(--layer);
    border-top-left-radius: 8px;
    border: 1px solid var(--stroke);
    border-right: 0;
    border-bottom: 0;
    overflow: hidden;
    position: relative;
  }
  .pane {
    position: absolute;
    inset: 0;
  }
  .pane[hidden] {
    display: none;
  }
  .status {
    grid-area: status;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 14px;
    font-size: 12px;
    color: var(--text3);
    background: var(--layer);
    border-top: 1px solid var(--stroke);
    white-space: nowrap;
    overflow: hidden;
  }
  .sep {
    width: 1px;
    height: 12px;
    background: var(--stroke2);
  }
  .warn {
    color: var(--warn);
  }
  .toast {
    position: fixed;
    bottom: 44px;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 16px;
    border-radius: 6px;
    background: var(--raised);
    box-shadow: var(--shadow);
    z-index: 100;
    border-left: 3px solid var(--accent);
    animation: rise 0.18s ease-out;
  }
  .toast-act {
    border: 0;
    background: transparent;
    color: var(--accent);
    font-weight: 600;
    padding: 0;
    cursor: pointer;
    white-space: nowrap;
  }
  .toast-act:hover {
    text-decoration: underline;
  }
  .tp-actions {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .tp-confirm {
    margin-top: 8px;
    padding: 10px;
    border-radius: 6px;
    background: var(--card);
    border: 1px solid var(--stroke2);
    display: grid;
    gap: 8px;
    font-size: 12.5px;
  }
  .tp-confirm p {
    margin: 0;
  }
  .tp-confirm-btns {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .toast.good {
    border-left-color: var(--good);
  }
  .toast.warn {
    border-left-color: var(--warn);
  }
  .toast.bad {
    border-left-color: var(--bad);
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translate(-50%, 6px);
    }
  }
</style>
