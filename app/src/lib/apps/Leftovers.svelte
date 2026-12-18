<script>
  import Responsibility from '../Responsibility.svelte';
  // Folders that programs no longer installed probably left behind. Guesses: nothing is
  // ever pre-checked, removal is to the Recycle Bin only, and only from your own folders.
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';
  import { api, bytes, ago, date, plural, errText } from '../api.js';
  import { app, toast, refreshTreeAfterDelete } from '../state.svelte.js';
  import { modal, rowKeys } from '../a11y.js';
  import './tidy.css';

  let items = $state([]);
  let elevated = $state(false);
  let loading = $state(true);
  let error = $state('');
  let filter = $state('all');
  let focused = $state(null);
  const checked = new SvelteSet();
  let phase = $state('browse'); // browse | review | running | done
  let result = $state(null);

  async function load() {
    loading = true;
    error = '';
    try {
      const r = await api.leftoversScan();
      items = r.items;
      elevated = r.elevated;
      for (const p of [...checked]) if (!items.some((l) => l.path === p && l.removable)) checked.delete(p);
    } catch (e) {
      error = errText(e);
    } finally {
      loading = false;
    }
  }
  load();

  // An uninstall finished: folders it left behind are new, so read them again.
  let seenApps = app.appsVersion;
  $effect(() => {
    const v = app.appsVersion;
    if (v === seenApps) return;
    seenApps = v;
    if (phase === 'browse' && !loading) load();
  });

  const ROOTS = { Local: 'AppData\\Local', Roaming: 'AppData\\Roaming', LocalLow: 'AppData\\LocalLow', ProgramData: 'ProgramData' };
  const FILTERS = [
    ['all', 'All', () => true],
    ['mine', 'In your folders', (l) => l.removable],
    ['admin', 'ProgramData', (l) => !l.removable],
  ];
  const counts = $derived(Object.fromEntries(FILTERS.map(([id, , f]) => [id, items.filter(f).length])));
  const shown = $derived(items.filter(FILTERS.find((f) => f[0] === filter)[2]));
  const sel = $derived(items.filter((l) => checked.has(l.path)));
  const selBytes = $derived(sel.reduce((s, l) => s + l.bytes, 0));
  const tabId = $derived(shown.some((l) => l.path === focused) ? focused : shown[0]?.path);
  const focusItem = $derived(items.find((l) => l.path === focused));
  const removable = $derived(shown.filter((l) => l.removable));
  const allShown = $derived(removable.length > 0 && removable.every((l) => checked.has(l.path)));

  function toggle(l) {
    if (!l.removable || elevated) return;
    checked.has(l.path) ? checked.delete(l.path) : checked.add(l.path);
  }
  function toggleAll() {
    if (allShown) removable.forEach((l) => checked.delete(l.path));
    else if (!elevated) removable.forEach((l) => checked.add(l.path));
  }

  async function run() {
    if (phase !== 'review') return;
    phase = 'running';
    const chosen = sel.map((l) => ({ path: l.path, name: l.name, bytes: l.bytes }));
    try {
      const r = await api.leftoversRemove(chosen.map((c) => c.path));
      result = { ...r, chosen };
      const gone = new Set(r.removed.map((p) => p.toLowerCase()));
      for (const c of chosen) if (gone.has(c.path.toLowerCase())) checked.delete(c.path);
      items = items.filter((l) => !gone.has(l.path.toLowerCase()));
      if (r.removed.length) await refreshTreeAfterDelete(); // the scan, if loaded, lost these folders
    } catch (e) {
      result = { removed: [], freed: 0, failed: [], error: errText(e), chosen };
    }
    phase = 'done';
  }

  function close() {
    if (phase === 'review') phase = 'browse';
    else if (phase === 'done') {
      if (result?.removed.length) toast(`Moved ${plural(result.removed.length, 'folder')} to the Recycle Bin · ${bytes(result.freed)}`, 'good', 4200, { label: 'Open Recycle Bin', onclick: () => api.openRecycleBin().catch(() => {}) });
      phase = 'browse';
      result = null;
    }
  }

  const nameOf = (p) => result?.chosen.find((c) => c.path.toLowerCase() === p.toLowerCase())?.name ?? p.split('\\').pop();
  const CONF = { 1: 'Low confidence', 2: 'Medium confidence' };
</script>

<div class="tidy">
  <section class="main">
    <header class="mh">
      <div class="title">
        <h2>Leftovers</h2>
        <span class="muted">{plural(items.length, 'folder')} · {bytes(items.reduce((s, l) => s + l.bytes, 0))}</span>
      </div>
      <button class="btn subtle icon" onclick={load} disabled={loading || phase !== 'browse'} aria-label="Look again" title="Look again"><Icon name="refresh" size={15} /></button>
    </header>

    {#if elevated}
      <div class="note warn"><Icon name="shield" size={15} /><span>VibeTree is running as administrator. Start it normally to remove leftovers from your own folders.</span></div>
    {:else}
      <div class="note"><Icon name="info" size={15} /><span>These are guesses: folders in your app data and ProgramData that no installed or running program claims and where nothing has changed for 90 days. Some hold settings or saved games you may want. Removed folders go to the Recycle Bin.</span></div>
    {/if}

    <div class="chips" role="tablist" aria-label="Show">
      {#each FILTERS as [id, label]}
        <button role="tab" aria-selected={filter === id} class:on={filter === id} onclick={() => (filter = id)}>{label}<span class="num">{counts[id] ?? 0}</span></button>
      {/each}
    </div>

    <div class="thead cols">
      <span><input type="checkbox" class="chk" checked={allShown} disabled={!removable.length || elevated} onchange={toggleAll} aria-label="Select all shown folders in your own app data" /></span>
      <span>Folder</span>
      <span class="r">Size</span>
      <span class="wide">Last change</span>
      <span class="wide">Removal</span>
    </div>

    <div class="rows" role="grid" aria-label="Leftover folders" aria-busy={loading}>
      {#if error}
        <p class="empty bad">{error}</p>
      {:else if loading && !items.length}
        <p class="empty muted">Looking for leftovers. Reading folder dates can take a moment…</p>
      {/if}
      {#each shown as l (l.path)}
        <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
        <div class="row cols" class:on={focused === l.path} data-row={l.path} role="row" aria-selected={checked.has(l.path)} tabindex={tabId === l.path ? 0 : -1} onclick={() => (focused = l.path)} onfocus={() => (focused = l.path)} onkeydown={(e) => rowKeys(e, { toggle: () => toggle(l), open: () => (focused = l.path), move: (id) => (focused = id) })}>
          <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checked.has(l.path)} disabled={!l.removable || elevated} onclick={(e) => (e.stopPropagation(), toggle(l))} aria-label="Select {l.name}" /></span>
          <span class="nt" role="gridcell">
            <b title={l.path}>{l.name}</b>
            <span class="muted">{ROOTS[l.root] ?? l.root}</span>
          </span>
          <span role="gridcell" class="num r">{bytes(l.bytes)}</span>
          <span role="gridcell" class="muted wide">{ago(l.newest)}</span>
          <span role="gridcell" class="wide">{#if l.removable}<span class="badge warn" title={CONF[l.confidence]}>Probably left behind</span>{:else}<span class="badge" title="Needs administrator">Delete it yourself</span>{/if}</span>
        </div>
      {:else}
        {#if !loading && !error}<p class="empty muted">{items.length ? 'Nothing here.' : 'No leftovers found. Every folder is claimed by a program, in use, or changed recently.'}</p>{/if}
      {/each}
    </div>

    <footer class="bar" class:show={sel.length > 0} inert={!sel.length}>
      <span><b class="num">{bytes(selBytes)}</b> <span class="muted">in {plural(sel.length, 'folder')}</span></span>
      <span class="spacer"></span>
      <button class="btn subtle" onclick={() => checked.clear()}>Clear</button>
      <button class="btn primary" disabled={elevated} onclick={() => (phase = 'review')}>Move to Recycle Bin</button>
    </footer>
  </section>

  <aside class="inspect">
    {#if focusItem}
      <div>
        <h4>{focusItem.name}</h4>
        <span class="guess">Probably left behind · {CONF[focusItem.confidence] ?? 'Low confidence'}</span>
      </div>
      <dl>
        <dt>Why VibeTree thinks so</dt>
        <dd>{focusItem.evidence}</dd>
        <dt>Size</dt>
        <dd>{bytes(focusItem.bytes)} <span class="muted">· {plural(focusItem.files, 'file')} · {focusItem.size_source === 'scan' ? 'from your scan' : 'measured just now'}</span></dd>
        <dt>Last change inside</dt>
        <dd>{date(focusItem.newest)} ({ago(focusItem.newest)})</dd>
        <dt>Where</dt>
        <dd><button class="path num" onclick={() => api.revealPath(focusItem.path).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={12} />{focusItem.path}</button></dd>
        <dt>Removal</dt>
        {#if focusItem.removable}
          <dd>Moves to the Recycle Bin, so you can restore it. Look inside first if you're not sure what it is.</dd>
        {:else}
          <dd>Needs administrator — delete it yourself in Explorer if you're sure. VibeTree doesn't remove folders from ProgramData.</dd>
          <dd><button class="btn" onclick={() => api.revealPath(focusItem.path).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={14} />Reveal in Explorer</button></dd>
        {/if}
      </dl>
    {:else}
      <p class="muted">Select a folder to see why it looks left behind, how big it is and when anything in it last changed.</p>
      <p class="muted small">VibeTree never checks these for you. Each one is a guess: a folder no installed program has the name of or lives in, that nothing running uses, and that hasn't changed in 90 days.</p>
    {/if}
  </aside>

  {#if phase !== 'browse'}
    <div class="scrim">
      <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="lo-title" use:modal={{ onclose: close, canClose: () => phase !== 'running' }}>
        {#if phase === 'review' || phase === 'running'}
          <h2 id="lo-title">Move {plural(sel.length, 'folder')} ({bytes(selBytes)}) to the Recycle Bin?</h2>
          <p class="muted">You can restore them from the Recycle Bin. If one is too big for it, Windows asks before deleting it for good.</p>
          <ol class="order">
            {#each sel as l (l.path)}
              <li>
                <span class="st"><Icon name="folder" size={14} /></span>
                <span class="jn"><span class="clip">{l.name}</span><span class="muted small clip">{l.path}</span></span>
                <span class="num muted">{bytes(l.bytes)}</span>
              </li>
            {/each}
          </ol>
          <Responsibility />
          <div class="dlg-actions">
            <button class="btn" disabled={phase === 'running'} onclick={close}>Cancel</button>
            <button class="btn primary" disabled={phase === 'running'} onclick={run}>{phase === 'running' ? 'Moving…' : 'Move to Recycle Bin'}</button>
          </div>
        {:else if result}
          <h2 id="lo-title">{result.removed.length ? `Moved ${plural(result.removed.length, 'folder')} (${bytes(result.freed)}) to the Recycle Bin` : 'Nothing was moved'}</h2>
          {#if result.error}<p class="line" role="status"><Icon name="warn" size={14} />{result.error}</p>{/if}
          <ol class="order">
            {#each result.removed as p (p)}
              <li><span class="st done"><Icon name="check" size={14} /></span><span class="jn"><span class="clip">{nameOf(p)}</span></span><span class="muted small">In the Recycle Bin</span></li>
            {/each}
            {#each result.failed as f (f.path)}
              <li><span class="st failed"><Icon name="warn" size={14} /></span><span class="jn"><span class="clip">{nameOf(f.path)}</span><span class="muted small">{f.why}</span></span><span class="muted small">Left alone</span></li>
            {/each}
          </ol>
          <div class="dlg-actions">
            <button class="btn primary" data-autofocus onclick={close}>Done</button>
          </div>
        {/if}
      </div>
    </div>
  {/if}
</div>

<style>
  .cols {
    --cols: 32px minmax(0, 1fr) 96px 120px 150px;
  }
  @container (max-width: 640px) {
    .cols {
      --cols: 32px minmax(0, 1fr) 96px;
    }
    .wide {
      display: none;
    }
  }
</style>
