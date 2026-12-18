<script>
  import Responsibility from '../Responsibility.svelte';
  // Registry entries whose program was checked and is missing. Only "broken" ones can be
  // removed, and each gets a .reg backup first. Nothing is pre-checked.
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';
  import { api, plural, errText } from '../api.js';
  import { app, toast } from '../state.svelte.js';
  import { modal, rowKeys } from '../a11y.js';
  import './tidy.css';

  let entries = $state([]);
  let info = $state(null); // { checked, assoc_capped, elevated, backup_dir }
  let loading = $state(true);
  let error = $state('');
  let filter = $state('all');
  let focused = $state(null);
  const checked = new SvelteSet();
  let phase = $state('browse'); // browse | review | running | done
  let results = $state([]);

  async function load() {
    loading = true;
    error = '';
    try {
      const r = await api.regcheckScan();
      entries = r.entries;
      info = { checked: r.checked, assoc_capped: r.assoc_capped, elevated: r.elevated, backup_dir: r.backup_dir };
      for (const id of [...checked]) if (!entries.some((e) => e.id === id && e.fixable)) checked.delete(id);
    } catch (e) {
      error = errText(e);
    } finally {
      loading = false;
    }
  }
  load();

  const KIND = { run: 'Starts with Windows', runonce: 'Runs once at sign-in', uninstall: 'Uninstall entry', apppaths: 'App path', assoc: 'File type' };
  const FILTERS = [
    ['all', 'All', () => true],
    ['broken', 'Broken', (e) => e.status === 'broken'],
    ['startup', 'Startup', (e) => e.kind === 'run' || e.kind === 'runonce'],
    ['uninstall', 'Uninstall entries', (e) => e.kind === 'uninstall'],
    ['apppaths', 'App paths', (e) => e.kind === 'apppaths'],
    ['assoc', 'File types', (e) => e.kind === 'assoc'],
    ['unknown', "Can't check", (e) => e.status !== 'broken'],
  ];
  const counts = $derived(Object.fromEntries(FILTERS.map(([id, , f]) => [id, entries.filter(f).length])));
  const shown = $derived(entries.filter(FILTERS.find((f) => f[0] === filter)[2]));
  const sel = $derived(entries.filter((e) => checked.has(e.id)));
  const selMachine = $derived(sel.filter((e) => e.machine).length);
  const tabId = $derived(shown.some((e) => e.id === focused) ? focused : shown[0]?.id);
  const focusEntry = $derived(entries.find((e) => e.id === focused));
  const fixable = $derived(shown.filter((e) => e.fixable));
  const allShown = $derived(fixable.length > 0 && fixable.every((e) => checked.has(e.id)));
  const elevated = $derived(!!info?.elevated);

  function toggle(e) {
    if (!e.fixable || elevated) return;
    checked.has(e.id) ? checked.delete(e.id) : checked.add(e.id);
  }
  function toggleAll() {
    if (allShown) fixable.forEach((e) => checked.delete(e.id));
    else if (!elevated) fixable.forEach((e) => checked.add(e.id));
  }

  async function run() {
    if (phase !== 'review') return;
    phase = 'running';
    const chosen = sel.map((e) => ({ id: e.id, name: e.name, kind: e.kind }));
    try {
      results = (await api.regcheckFix(chosen.map((c) => c.id))).map((r) => ({ ...r, name: chosen.find((c) => c.id === r.id)?.name ?? r.id, kind: chosen.find((c) => c.id === r.id)?.kind }));
      const done = new Set(results.filter((r) => r.state === 'done').map((r) => r.id));
      for (const id of done) checked.delete(id);
      entries = entries.filter((e) => !done.has(e.id));
    } catch (e) {
      // The call broke off, so nothing says what was removed. Don't call them failed; re-read the registry.
      results = chosen.map((c) => ({ id: c.id, name: c.name, kind: c.kind, state: 'unknown', detail: `Result unknown: ${errText(e)}`, backup: '' }));
      checked.clear();
      load();
    }
    phase = 'done';
  }

  const removed = $derived(results.filter((r) => r.state === 'done').length);
  function close() {
    if (phase === 'review') phase = 'browse';
    else if (phase === 'done') {
      if (removed) toast(`Removed ${plural(removed, 'registry entry', 'registry entries')}. Backups are in ${info?.backup_dir}.`, 'good', 6000);
      phase = 'browse';
      results = [];
    }
  }
  const STATE = { done: 'Removed', failed: 'Failed', unknown: 'Unknown', skipped: 'Left alone' };
  const unknownCount = $derived(results.filter((r) => r.state === 'unknown').length);

  // An uninstall finished: entries it left behind (or removed) change, so read them again.
  let seenApps = app.appsVersion;
  $effect(() => {
    const v = app.appsVersion;
    if (v === seenApps) return;
    seenApps = v;
    if (phase === 'browse' && !loading) load();
  });

  $effect(() => {
    if (filter !== 'all' && !counts[filter]) filter = 'all';
  });
</script>

<div class="tidy">
  <section class="main">
    <header class="mh">
      <div class="title">
        <h2>Broken entries</h2>
        <span class="muted">{plural(entries.filter((e) => e.status === 'broken').length, 'broken entry', 'broken entries')}{info ? ` · ${info.checked.toLocaleString('en-US')} checked` : ''}</span>
      </div>
      <button class="btn subtle icon" onclick={load} disabled={loading || phase !== 'browse'} aria-label="Check again" title="Check again"><Icon name="refresh" size={15} /></button>
    </header>

    {#if elevated}
      <div class="note warn"><Icon name="shield" size={15} /><span>VibeTree is running as administrator. Start it normally to fix registry entries: their backups go in your own folders.</span></div>
    {:else}
      <div class="note"><Icon name="info" size={15} /><span>Only entries whose program VibeTree checked and found missing are called broken. Anything it can't check, like a drive that isn't connected, is left alone. Each entry is saved to a .reg backup before it's removed{info?.assoc_capped ? '. File types were only partly checked: there are a great many' : ''}.</span></div>
    {/if}

    <div class="chips" role="tablist" aria-label="Show">
      {#each FILTERS as [id, label]}
        {#if id === 'all' || counts[id]}
          <button role="tab" aria-selected={filter === id} class:on={filter === id} onclick={() => (filter = id)}>{label}<span class="num">{counts[id] ?? 0}</span></button>
        {/if}
      {/each}
    </div>

    <div class="thead cols">
      <span><input type="checkbox" class="chk" checked={allShown} disabled={!fixable.length || elevated} onchange={toggleAll} aria-label="Select all shown broken entries" /></span>
      <span>Entry</span>
      <span class="wide">Points at</span>
      <span class="wide">For</span>
      <span>Status</span>
    </div>

    <div class="rows" role="grid" aria-label="Registry entries" aria-busy={loading}>
      {#if error}
        <p class="empty bad">{error}</p>
      {:else if loading && !entries.length}
        <p class="empty muted">Checking startup, uninstall, App Paths and file-type entries…</p>
      {/if}
      {#each shown as e (e.id)}
        <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
        <div class="row cols" class:on={focused === e.id} data-row={e.id} role="row" aria-selected={checked.has(e.id)} tabindex={tabId === e.id ? 0 : -1} onclick={() => (focused = e.id)} onfocus={() => (focused = e.id)} onkeydown={(ev) => rowKeys(ev, { toggle: () => toggle(e), open: () => (focused = e.id), move: (id) => (focused = id) })}>
          <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checked.has(e.id)} disabled={!e.fixable || elevated} onclick={(ev) => (ev.stopPropagation(), toggle(e))} aria-label="Select {e.name}" /></span>
          <span class="nt" role="gridcell">
            <b title={e.name}>{e.name}</b>
            <span class="muted">{KIND[e.kind] ?? e.kind}</span>
          </span>
          <span role="gridcell" class="muted small clip wide" title={e.target}>{e.target}</span>
          <span role="gridcell" class="muted wide">{e.machine ? 'Everyone' : 'You'}</span>
          <span role="gridcell">{#if e.status === 'broken'}<span class="badge warn">Broken</span>{:else}<span class="badge">Can't check</span>{/if}</span>
        </div>
      {:else}
        {#if !loading && !error}<p class="empty muted">{entries.length ? 'Nothing here.' : 'No broken entries found.'}</p>{/if}
      {/each}
    </div>

    <footer class="bar" class:show={sel.length > 0} inert={!sel.length}>
      <span><b class="num">{plural(sel.length, 'entry', 'entries')}</b> <span class="muted">{selMachine ? `· ${selMachine} for everyone` : ''}</span></span>
      <span class="spacer"></span>
      <button class="btn subtle" onclick={() => checked.clear()}>Clear</button>
      <button class="btn primary" disabled={elevated} onclick={() => (phase = 'review')}>Remove {plural(sel.length, 'entry', 'entries')}</button>
    </footer>
  </section>

  <aside class="inspect">
    {#if focusEntry}
      <div>
        <h4>{focusEntry.name}</h4>
        <span class="muted">{KIND[focusEntry.kind]} · {focusEntry.machine ? 'for everyone on this PC' : 'just for you'}</span>
      </div>
      <dl>
        <dt>{focusEntry.status === 'broken' ? 'Why it is broken' : "Why it can't be checked"}</dt>
        <dd>{focusEntry.evidence}</dd>
        <dt>File checked</dt>
        <dd><code>{focusEntry.target}</code></dd>
        <dt>Stored command</dt>
        <dd><code>{focusEntry.command}</code></dd>
        <dt>Registry key</dt>
        <dd><code>{focusEntry.key}</code></dd>
        {#if focusEntry.value}
          <dt>Value</dt>
          <dd><code>{focusEntry.value}</code></dd>
        {/if}
        <dt>Fix</dt>
        {#if focusEntry.kind === 'assoc'}
          <dd>VibeTree doesn't change file types. Pick the app that should open them in Settings.</dd>
          <dd><button class="btn" onclick={() => api.openSettings('defaultapps').catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={14} />Open Default apps</button></dd>
        {:else if focusEntry.fixable}
          <dd>Removes the {focusEntry.value ? 'value' : 'key'} after saving a .reg backup of it in <span class="num">{info?.backup_dir}</span>. Double-click the backup to put it back.{focusEntry.machine ? ' Needs administrator approval.' : ''}</dd>
        {:else}
          <dd>Left alone: VibeTree only removes entries it could check.</dd>
        {/if}
      </dl>
    {:else}
      <p class="muted">Select an entry to see the file it points at, why VibeTree thinks it is missing, and where it lives in the registry.</p>
      <p class="muted small">Startup entries, uninstall entries and App Paths can be removed, each after a .reg backup. File types are only reported: Settings → Default apps fixes them properly.</p>
    {/if}
  </aside>

  {#if phase !== 'browse'}
    <div class="scrim">
      <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="re-title" use:modal={{ onclose: close, canClose: () => phase !== 'running' }}>
        {#if phase === 'review' || phase === 'running'}
          <h2 id="re-title">Remove {plural(sel.length, 'registry entry', 'registry entries')}?</h2>
          <p class="muted">A backup .reg file of each is saved first in {info?.backup_dir}. If a backup can't be saved, that entry is left alone.</p>
          <ol class="order">
            {#each sel as e (e.id)}
              <li>
                <span class="st"><Icon name="file" size={14} /></span>
                <span class="jn"><span class="clip">{e.name}</span><span class="muted small clip">{KIND[e.kind]} · {e.target}</span></span>
                <span class="muted small">{e.machine ? 'Everyone' : 'You'}</span>
              </li>
            {/each}
          </ol>
          {#if selMachine}<p class="line"><Icon name="shield" size={14} />{plural(selMachine, 'entry is', 'entries are')} for everyone on this PC. Windows asks for administrator approval once, and VibeTree checks each again before removing it.</p>{/if}
          <Responsibility />
          <div class="dlg-actions">
            <button class="btn" disabled={phase === 'running'} onclick={close}>Cancel</button>
            <button class="btn primary" disabled={phase === 'running'} onclick={run}>{phase === 'running' ? 'Removing…' : 'Back up and remove'}</button>
          </div>
        {:else}
          <h2 id="re-title">{removed ? `Removed ${plural(removed, 'entry', 'entries')}` : unknownCount ? 'Result unknown' : 'Nothing was removed'}</h2>
          {#if unknownCount}<p class="muted">The request didn't finish cleanly, so some entries may have been removed. The list was read again to show what is left.</p>{/if}
          {#if removed || results.some((r) => r.backup)}<p class="muted">Backups are in {info?.backup_dir}. Double-click one to put its entry back.</p>{/if}
          <ol class="order">
            {#each results as r (r.id)}
              <li>
                <span class="st {r.state}">{#if r.state === 'done'}<Icon name="check" size={14} />{:else if r.state === 'failed' || r.state === 'unknown'}<Icon name="warn" size={14} />{:else}<Icon name="close" size={12} />{/if}</span>
                <span class="jn"><span class="clip">{r.name}</span>{#if r.detail}<span class="muted small">{r.detail}</span>{/if}</span>
                <span class="muted small">{STATE[r.state] ?? r.state}</span>
              </li>
            {/each}
          </ol>
          <div class="dlg-actions">
            {#if (removed || results.some((r) => r.backup)) && info?.backup_dir}<button class="btn" onclick={() => api.revealPath(results.find((r) => r.backup)?.backup || info.backup_dir).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={14} />Show backups</button>{/if}
            <button class="btn primary" data-autofocus onclick={close}>Done</button>
          </div>
        {/if}
      </div>
    </div>
  {/if}
</div>

<style>
  .cols {
    --cols: 32px minmax(0, 1.2fr) minmax(0, 1fr) 76px 92px;
  }
  @container (max-width: 640px) {
    .cols {
      --cols: 32px minmax(0, 1fr) 92px;
    }
    .wide {
      display: none;
    }
  }
</style>
