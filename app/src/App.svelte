<script>
  import Responsibility from './lib/Responsibility.svelte';
  import FirstRun from './lib/FirstRun.svelte';
  import Toast from './lib/shell/Toast.svelte';
  import Unreadable from './lib/shell/Unreadable.svelte';
  import FolderDrop from './lib/shell/FolderDrop.svelte';
  import { onMount, tick } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import Icon from './lib/Icon.svelte';
  import { api, inTauri, bytes, count, duration, errText, plural, ago, nowUnix } from './lib/api.js';
  import { app, toast, setTree, startScan, toggleStage, rememberView, stagedList, normPath, refreshTreeAfterDelete } from './lib/state.svelte.js';
  import { modal, modalOpen } from './lib/a11y.js';
  import Disk from './views/Disk.svelte';
  import Cleanup from './views/Cleanup.svelte';
  import Apps from './views/Apps.svelte';
  import Performance from './views/Performance.svelte';

  const win = inTauri ? getCurrentWindow() : null;
  let maximized = $state(false);
  let visited = $state({ disk: true });
  $effect(() => {
    visited[app.view] = true;
    rememberView(app.view);
  });

  // While the last scan is being reopened Disk shows a quiet line instead of the drive picker.
  let opening = $state(true);
  async function reopen() {
    try {
      const last = (await api.current().catch(() => null)) ?? (await api.reopenLast());
      // A scan started meanwhile wins.
      if (last && !app.scanning && !app.summary) setTree(last);
    } catch {
      // Nothing to reopen: the picker is the right start.
    } finally {
      opening = false;
    }
  }

  onMount(async () => {
    reopen();
    // Can take seconds with a disconnected network drive, so nothing waits for it.
    api
      .environment()
      .then((e) => {
        app.env = e;
      })
      .catch((e) => toast(errText(e), 'bad'));
    if (win) {
      maximized = await win.isMaximized();
      win.onResized(async () => (maximized = await win.isMaximized()));
    }
  });

  // ---------- command bar ----------
  const LIMIT = 40;
  let q = $state('');
  let results = $state([]);
  let more = $state(false); // there are matches beyond the ones listed
  let searched = $state(''); // the text `results` belongs to
  let cmdOpen = $state(false);
  let cmdIndex = $state(0);
  let cmdInput;
  let mainEl;
  let searchSeq = 0;

  $effect(() => {
    const text = q.trim();
    const seq = ++searchSeq;
    if (!text || !app.summary) {
      results = [];
      searched = '';
      return;
    }
    const t = setTimeout(async () => {
      const r = await api.search(text, LIMIT + 1).catch(() => []);
      if (seq === searchSeq) {
        results = r.slice(0, LIMIT);
        more = r.length > LIMIT;
        searched = text;
        cmdIndex = 0;
      }
    }, 120);
    return () => clearTimeout(t);
  });

  // Focus goes back to where it was before the bar took it, or to the view if that is gone or
  // now hidden.
  let cmdReturn = null;
  async function closeCmd() {
    const back = cmdReturn;
    cmdReturn = null;
    cmdOpen = false;
    await tick();
    if (back?.isConnected && !back.disabled && back.getClientRects().length) back.focus({ preventScroll: true });
    else mainEl?.focus({ preventScroll: true });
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
      cmdInput?.focus();
      cmdOpen = true;
    }
  }

  const cmdShown = $derived(cmdOpen && !!q.trim());
  // Keep the highlighted result in view as the arrow keys walk the list.
  $effect(() => {
    if (cmdShown && results.length) document.getElementById(`cmd-opt-${cmdIndex}`)?.scrollIntoView({ block: 'nearest' });
  });

  function cmdKey(e) {
    if (e.isComposing) return;
    if (e.key === 'ArrowDown') (cmdIndex = Math.max(0, Math.min(cmdIndex + 1, results.length - 1))), e.preventDefault();
    else if (e.key === 'ArrowUp') (cmdIndex = Math.max(cmdIndex - 1, 0)), e.preventDefault();
    else if (e.key === 'Enter') {
      // Without this the key press lands on the button that gets focus back.
      e.preventDefault();
      if (searched === q.trim() && results[cmdIndex]) pick(results[cmdIndex]);
    } else if (e.key === 'Escape') (e.preventDefault(), closeCmd());
  }

  // ---------- reclaim tray ----------
  let trayOpen = $state(false);
  let recycling = $state(false);
  const staged = $derived(stagedList());
  const stagedBytes = $derived(staged.reduce((s, x) => s + x.alloc, 0));
  const trayBytes = $derived(stagedBytes + app.cleanupStaged.bytes + app.appsStaged.bytes);
  const trayCount = $derived(staged.length + app.cleanupStaged.count + app.appsStaged.count);

  // What the last move did, shown in the tray so failed paths aren't reduced to a count.
  let report = $state(null); // { moved, forGood, failed: [path], refused: [[path, why]], error }
  let confirmRecycle = $state(false);
  const failedSet = $derived(new Set((report?.failed ?? []).map(normPath)));
  const noBin = $derived(!!app.summary?.no_bin); // removing anything here deletes it for good
  $effect(() => {
    void app.treeId; // a new scan makes the old report meaningless; a refresh after delete must not clear it
    report = null;
    confirmRecycle = false;
  });
  $effect(() => {
    if (!staged.length || !trayOpen) confirmRecycle = false;
  });

  function clearStaged() {
    const was = staged;
    const tree = app.treeId;
    app.staged = {};
    confirmRecycle = false;
    toast(`Unstaged ${plural(was.length, 'item')}.`, 'info', 7000, {
      label: 'Undo',
      onclick() {
        // Ids belong to one tree, so they can't be put back into another.
        if (app.treeId !== tree) return toast("There's a newer scan, so these can't be staged again.", 'warn');
        for (const s of was) if (!app.staged[s.id]) toggleStage(s, s.path, true);
      },
    });
  }

  const openBin = { label: 'Open Recycle Bin', onclick: () => api.openRecycleBin().catch((e) => toast(errText(e), 'bad')) };

  /** The folder an item is in, in two pieces: the end stays readable when the start is cut. */
  function folderOf(path = '') {
    const cut = path.lastIndexOf('\\');
    let dir = path.slice(0, Math.max(cut, 0));
    if (/^[A-Za-z]:$/.test(dir)) dir += '\\';
    const end = dir.lastIndexOf('\\', dir.length - 2);
    return end > 0 ? [dir.slice(0, end), dir.slice(end)] : ['', dir];
  }

  async function recycleStaged() {
    if (recycling || app.scanning || !staged.length) return;
    recycling = true;
    const forGood = noBin; // what the confirmation said
    confirmRecycle = false;
    try {
      const items = staged;
      const r = await api.recycle(items.map((s) => ({ id: s.id, path: s.path })), forGood);
      const removed = r.removed ?? [];
      const refused = r.refused ?? [];
      const never = new Set(refused.map(([p]) => normPath(p)));
      for (const id of removed) delete app.staged[id];
      // Asking again wouldn't change a refusal, so those don't stay staged.
      for (const s of items) if (never.has(normPath(s.path ?? ''))) delete app.staged[s.id];
      if (app.selected != null && removed.includes(app.selected)) app.selected = null;
      const failed = (r.failed ?? []).filter((p) => !never.has(normPath(p)));
      report = { moved: removed.length, forGood, failed, refused, error: r.error ?? null };
      const n = plural(removed.length, 'item');
      const parts = [
        !removed.length ? `Nothing was ${forGood ? 'deleted' : 'moved'}.` : forGood ? `Deleted ${n} for good (${bytes(r.freed)}).` : `Moved ${n} (${bytes(r.freed)}). Space comes back when you empty the Recycle Bin.`,
        r.error,
        !r.error && failed.length && `${plural(failed.length, 'item')} couldn't be ${forGood ? 'deleted' : 'moved'}.`,
        refused.length && `${plural(refused.length, 'item')} left alone.`,
      ];
      const trouble = r.error || failed.length || refused.length;
      toast(parts.filter(Boolean).join(' '), trouble ? 'warn' : 'good', 8000, removed.length && !forGood ? openBin : null);
      if (!Object.keys(app.staged).length && !trouble && !app.cleanupStaged.count && !app.appsStaged.count) trayOpen = false;
    } catch (e) {
      report = { moved: 0, forGood, failed: [], refused: [], error: errText(e) };
      toast(errText(e), 'bad');
    } finally {
      recycling = false;
      await refreshTreeAfterDelete();
    }
  }

  const meta = $derived(app.summary?.meta);
  const used = $derived(meta && meta.volume_total ? meta.volume_total - meta.volume_free : 0);
  // Coverage only means something when the whole drive was scanned.
  const wholeDrive = $derived(!!meta && /^[A-Za-z]:\\?$/.test(meta.root_path));

  const fast = $derived(meta?.mode === 'mft');
  const againText = $derived(app.scanning ? `Scanning ${app.scanning.target}` : meta ? `Scan ${meta.root_path} again (${fast ? 'fast' : 'folder'} scan${fast && !app.env?.elevated ? ', asks for administrator' : ''})` : '');
  function scanAgain() {
    app.view = 'disk'; // progress shows there
    startScan(meta.root_path, fast);
  }

  // How old an earlier scan is, kept up to date while it is on screen.
  let now = $state(nowUnix());
  $effect(() => {
    if (!app.summary?.saved) return;
    now = nowUnix();
    const t = setInterval(() => (now = nowUnix()), 60000);
    return () => clearInterval(t);
  });
  function since(unix) {
    const s = now - unix;
    if (s < 60) return 'just now';
    if (s < 3600) return `${plural(Math.floor(s / 60), 'minute')} ago`;
    if (s < 86400) return `${plural(Math.floor(s / 3600), 'hour')} ago`;
    return ago(unix).toLowerCase();
  }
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
      <button class="target" title={againText} aria-label={againText} disabled={!!app.scanning} onclick={scanAgain}>
        <Icon name={meta.root_path.startsWith('\\\\') ? 'network' : 'disk'} size={14} />
        <span>{meta.root_path}</span>
        <span class="muted">{bytes(app.summary.root.alloc)}</span>
        <Icon name="refresh" size={13} />
      </button>
    {/if}

    <div class="cmd" class:open={cmdShown}>
      <Icon name="search" size={14} />
      <input
        bind:this={cmdInput}
        bind:value={q}
        onfocus={(e) => ((cmdOpen = true), (cmdReturn = e.relatedTarget))}
        onblur={() => (cmdOpen = false)}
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
        <!-- Pressing the mouse in the list must not take focus out of the box. -->
        <div class="results" role="presentation" onmousedown={(e) => e.preventDefault()}>
          <div id="cmd-list" role="listbox" aria-label="Matches">
            {#each results as r, i (r[0].id)}
              <button id="cmd-opt-{i}" class="res" class:on={i === cmdIndex} role="option" tabindex="-1" aria-selected={i === cmdIndex} onclick={() => pick(r)} onmouseenter={() => (cmdIndex = i)}>
                <Icon name={r[0].dir ? 'folder' : 'file'} size={14} />
                <span class="rn">{r[0].name}</span>
                <span class="rp muted">{r[1]}</span>
                <span class="num muted">{bytes(r[0].alloc)}</span>
              </button>
            {/each}
          </div>
          <div class="hits muted" role="status">
            {#if searched !== q.trim()}
              {#if !results.length}Searching…{/if}
            {:else if !results.length}
              No names contain “{searched}”.
            {:else if more}
              Showing the {LIMIT} largest. Type more of the name to narrow it down.
            {/if}
            {#if searched === q.trim() && app.summary?.saved === 'recent'}
              Small files aren't kept from an earlier scan, so they can't be found here.
            {/if}
          </div>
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
            <b class="tp-h" tabindex="-1" data-autofocus={confirmRecycle ? undefined : ''}>Reclaim tray</b>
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
                  {@const [head, tail] = folderOf(s.path)}
                  <div class="tp-row" class:failed>
                    <Icon name={s.dir ? 'folder' : 'file'} size={14} />
                    <span class="tp-item" title={failed ? `Couldn't be ${report.forGood ? 'deleted' : 'moved'}: ${s.path}` : s.path}>
                      <span class="tp-name">{s.name}</span>
                      <span class="tp-path muted"><span class="ph">{head}</span><span class="pt">{tail}</span></span>
                    </span>
                    <span class="num muted">{bytes(s.alloc)}</span>
                    <button class="x" aria-label="Unstage {s.name}" onclick={() => delete app.staged[s.id]}><Icon name="close" size={12} /></button>
                  </div>
                {/each}
              </div>
              {#if confirmRecycle}
                <div class="tp-confirm" role="alert">
                  <p>
                    {noBin ? 'Delete' : 'Move'} <b>{staged.length} {staged.length === 1 ? 'item' : 'items'}</b> (<span class="num">{bytes(stagedBytes)}</span>){noBin ? ' for good' : ' to the Recycle Bin'}?
                  </p>
                  {#if noBin}
                    <p class="warn">This drive has no Recycle Bin. You can't get these back.</p>
                  {:else}
                    <p>Space comes back when you empty the Recycle Bin, not before.</p>
                  {/if}
                  <Responsibility />
                  <div class="tp-confirm-btns">
                    <button class="btn subtle" data-autofocus disabled={recycling} onclick={() => (confirmRecycle = false)}>Cancel</button>
                    <button class="btn primary" disabled={recycling || !!app.scanning} onclick={recycleStaged}>
                      <Icon name="trash" size={14} />{recycling ? (noBin ? 'Deleting…' : 'Moving…') : noBin ? 'Delete for good' : 'Confirm move'}
                    </button>
                  </div>
                </div>
              {:else}
                <button class="btn primary full" disabled={recycling || !!app.scanning} onclick={() => (confirmRecycle = true)}>
                  <Icon name="trash" size={15} />{recycling ? (noBin ? 'Deleting…' : 'Moving…') : noBin ? `Delete ${staged.length} for good` : `Move ${staged.length} to Recycle Bin`}
                </button>
              {/if}
            </div>
          {/if}
          {#if report && (report.failed.length || report.refused.length || report.error)}
            <div class="tp-report" role="alert">
              <div class="tp-title">
                <b>{!report.moved ? `Nothing was ${report.forGood ? 'deleted' : 'moved'}` : `${report.forGood ? 'Deleted' : 'Moved'} ${plural(report.moved, 'item')}${report.error ? ', then stopped' : ''}`}</b>
                <button class="x" aria-label="Dismiss" onclick={() => (report = null)}><Icon name="close" size={12} /></button>
              </div>
              {#if report.error}<p>{report.error}</p>{/if}
              {#if report.failed.length}
                <p class="muted">{report.failed.length} couldn't be {report.forGood ? 'deleted' : 'moved'} and {report.failed.length === 1 ? 'is' : 'are'} still staged:</p>
                <ul class="tp-failed">
                  {#each report.failed as f}<li class="num" title={f}>{f}</li>{/each}
                </ul>
              {/if}
              {#if report.refused.length}
                <p class="muted">VibeTree doesn't {report.forGood ? 'delete' : 'move'} {report.refused.length === 1 ? 'this one, so it was' : 'these, so they were'} unstaged:</p>
                <ul class="tp-failed">
                  {#each report.refused as [p, why]}<li class="tp-kept"><span class="num" title={p}>{p}</span><span>{why}.</span></li>{/each}
                </ul>
              {/if}
              {#if report.moved && !report.forGood}
                <p>Space comes back when you empty the Recycle Bin. <button class="link" onclick={openBin.onclick}>Open Recycle Bin</button></p>
              {/if}
            </div>
          {/if}
          {#if app.cleanupStaged.count}
            <button class="tp-link" onclick={() => ((app.view = 'cleanup'), (trayOpen = false))}>
              <Icon name="broom" size={15} /><span>{plural(app.cleanupStaged.count, 'cleanup item')}</span><span class="num muted">{bytes(app.cleanupStaged.bytes)}</span><Icon name="chevR" size={14} />
            </button>
          {/if}
          {#if app.appsStaged.count}
            <button class="tp-link" onclick={() => ((app.view = 'apps'), (app.appsSection = 'apps'), (trayOpen = false))}>
              <Icon name="apps" size={15} /><span>{plural(app.appsStaged.count, 'app')} to uninstall</span><span class="num muted">{app.appsStaged.bytes ? bytes(app.appsStaged.bytes) : ''}</span><Icon name="chevR" size={14} />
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

  <main class="content" tabindex="-1" bind:this={mainEl}>
    <div class="pane" hidden={app.view !== 'disk'}>
      {#if opening && !app.summary && !app.scanning}
        <p class="opening muted" role="status">Opening your last scan…</p>
      {:else}
        <Disk />
      {/if}
    </div>
    <!-- Views mount on first visit and stay mounted, so their scans survive switching. -->
    {#if visited.cleanup}<div class="pane" hidden={app.view !== 'cleanup'}><Cleanup /></div>{/if}
    {#if visited.apps}<div class="pane" hidden={app.view !== 'apps'}><Apps /></div>{/if}
    {#if visited.perf}<div class="pane" hidden={app.view !== 'perf'}><Performance /></div>{/if}
  </main>

  <footer class="status">
    {#if app.scanning}
      <span>Scanning {app.scanning.target}…</span>
    {:else if meta}
      <span class="root" title={meta.root_path}>{meta.root_path}</span>
      <span class="sep"></span>
      {#if app.summary.saved}
        <span title="Scanned {new Date(meta.started * 1000).toLocaleString()}. Sizes may have changed since; scan again to remove anything.">{app.summary.saved === 'recent' ? 'Last scan' : 'Saved scan'}, {since(meta.started)}</span>
      {:else}
        <span>{fast ? 'Fast scan' : 'Folder scan'} · {duration(meta.duration_ms)}</span>
      {/if}
      {#if app.summary.saved !== 'recent'}<span class="sep"></span><span>{count(app.summary.root.files)} files</span>{/if}
      {#if meta.denied}
        <span class="sep"></span>
        <Unreadable />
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
      <span>{bytes(meta.volume_free)} free{app.summary.saved ? ' then' : ''}</span>
      <span class="sep"></span>
    {/if}
    <span>{app.env?.elevated ? 'Administrator' : 'Standard user'}</span>
    {#if !inTauri}<span class="sep"></span><span class="warn">Sample data (browser preview)</span>{/if}
  </footer>

  <FirstRun />

  <FolderDrop />
  <Toast />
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
    min-width: 0;
    white-space: nowrap;
  }
  .target:hover {
    background: var(--layer2);
  }
  .target:disabled {
    opacity: 0.6;
    pointer-events: none;
  }
  .target span:nth-child(2) {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .target .muted {
    flex: none;
  }
  .cmd {
    position: relative;
    flex: 0 100 auto; /* the search box gives way first in a narrow window */
    min-width: 160px;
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
    display: flex;
    flex-direction: column;
    max-height: 420px;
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
  #cmd-list {
    overflow: auto;
    min-height: 0;
  }
  .hits:not(:empty) {
    flex: none;
    padding: 8px 10px;
    font-size: 12px;
  }
  .spacer {
    flex: 1;
    align-self: stretch;
  }
  .tray-wrap {
    position: relative;
    flex: none;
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
    white-space: nowrap;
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
    width: 400px;
    max-height: calc(100vh - 100px);
    overflow: auto;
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
  .tp-h {
    outline: none;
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
    max-height: min(220px, 28vh); /* leaves room for the confirmation in a short window */
    overflow: auto;
    border-radius: 6px;
    background: var(--layer2);
  }
  .tp-row {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto 24px;
    gap: 8px;
    align-items: center;
    height: 44px;
    padding: 0 6px 0 10px;
    border-bottom: 1px solid var(--stroke);
  }
  .tp-row:last-child {
    border-bottom: 0;
  }
  .tp-item {
    display: grid;
    min-width: 0;
  }
  .tp-name,
  .ph,
  .pt {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tp-path {
    display: flex;
    font-size: 11px;
    line-height: 15px;
  }
  .pt {
    flex: none;
    max-width: 65%;
  }
  .link {
    border: 0;
    background: transparent;
    color: var(--accent);
    padding: 0;
    font-size: 12px;
  }
  .link:hover {
    text-decoration: underline;
  }
  .link:disabled {
    opacity: 0.45;
    pointer-events: none;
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
  .tp-failed .tp-kept {
    display: grid;
    white-space: normal;
  }
  .tp-kept .num {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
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
    outline: none;
  }
  .opening {
    display: grid;
    place-items: center;
    height: 100%;
    margin: 0;
    animation: appear 0.2s 0.4s both;
  }
  @keyframes appear {
    from {
      opacity: 0;
    }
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
  .root {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sep {
    flex: none;
    width: 1px;
    height: 12px;
    background: var(--stroke2);
  }
  .warn {
    color: var(--warn);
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
</style>
