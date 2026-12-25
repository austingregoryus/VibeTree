<script>
  import Responsibility from '../lib/Responsibility.svelte';
  import { onDestroy } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../lib/Icon.svelte';
  import { api, bytes, ago, date, plural, errText, nowUnix } from '../lib/api.js';
  import { app, toast } from '../lib/state.svelte.js';
  import { modal, rowKeys } from '../lib/a11y.js';
  import Leftovers from '../lib/apps/Leftovers.svelte';
  import BrokenEntries from '../lib/apps/BrokenEntries.svelte';

  // Installed apps, folders uninstalled apps left behind, and broken registry entries. The
  // other two load when first opened and stay mounted, so switching back keeps their state.
  const SECTIONS = [
    ['apps', 'Installed apps'],
    ['leftovers', 'Leftovers'],
    ['broken', 'Broken entries'],
  ];
  const section = $derived(app.appsSection);
  const opened = $state({ apps: true });
  function pick(id) {
    app.appsSection = id;
    opened[id] = true;
  }
  function sectionKeys(e) {
    const i = SECTIONS.findIndex((x) => x[0] === section);
    const j = e.key === 'ArrowRight' ? i + 1 : e.key === 'ArrowLeft' ? i - 1 : e.key === 'Home' ? 0 : e.key === 'End' ? SECTIONS.length - 1 : null;
    if (j == null) return;
    e.preventDefault();
    const to = SECTIONS[(j + SECTIONS.length) % SECTIONS.length][0];
    pick(to);
    e.currentTarget.querySelector(`[data-section="${to}"]`)?.focus();
  }

  let list = $state([]);
  let tracking = $state(null);
  let loading = $state(true);
  let error = $state('');
  let q = $state('');
  let preset = $state('all');
  let sort = $state({ key: 'bytes', dir: -1 });
  let focused = $state(null);
  const checked = new SvelteSet();
  let phase = $state('browse'); // browse | review | queue
  let queue = $state([]);
  let running = $state(false);
  let starting = $state(false); // start() is in flight
  let stopping = $state(false); // asked to stop after the app being removed now
  let pollNote = $state(''); // quiet notice while the queue can't be read
  let timer;
  let dead = false;

  async function load(refresh = false) {
    loading = true;
    error = '';
    try {
      const r = await api.appsList(refresh);
      list = r.apps;
      tracking = r.tracking;
      for (const id of [...checked]) if (!list.some((a) => a.id === id)) checked.delete(id);
    } catch (e) {
      error = errText(e);
    } finally {
      loading = false;
    }
  }
  load();

  const SIX_MONTHS = 182 * 86400;
  const PRESETS = [
    ['all', 'All apps', () => true],
    ['unused', 'Unused 6+ months', (a) => a.last_used > 0 && a.last_used < nowUnix() - SIX_MONTHS],
    ['unknown', 'No record of use', (a) => !a.last_used],
    ['big', 'Over 1 GB', (a) => a.bytes >= 1024 ** 3],
    ['needs', 'Needs clicks', (a) => a.mode !== 'silent'],
  ];
  const counts = $derived(Object.fromEntries(PRESETS.map(([id, , f]) => [id, list.filter(f).length])));

  const shown = $derived.by(() => {
    const f = PRESETS.find((p) => p[0] === preset)[2];
    const text = q.trim().toLowerCase();
    const out = list.filter((a) => f(a) && (!text || a.name.toLowerCase().includes(text) || a.publisher.toLowerCase().includes(text)));
    const k = sort.key;
    out.sort((x, y) => {
      const a = x[k],
        b = y[k];
      if (typeof a === 'string') return a.localeCompare(b) * sort.dir;
      return ((a || 0) - (b || 0)) * sort.dir;
    });
    return out;
  });
  const shownBytes = $derived(shown.reduce((s, a) => s + a.bytes, 0));

  function sortBy(key) {
    sort = sort.key === key ? { key, dir: -sort.dir } : { key, dir: key === 'name' ? 1 : -1 };
  }

  const sel = $derived(list.filter((a) => checked.has(a.id)));
  const selBytes = $derived(sel.reduce((s, a) => s + a.bytes, 0));
  // The real run order: per-user apps first, unelevated, then every machine-wide app in one
  // administrator step. Within each step silent ones go first, bigger first.
  const byMode = (a, b) => (a.mode !== 'silent') - (b.mode !== 'silent') || b.bytes - a.bytes;
  const userApps = $derived(sel.filter((a) => !a.machine).sort(byMode));
  const machineApps = $derived(sel.filter((a) => a.machine).sort(byMode));
  const order = $derived([...userApps, ...machineApps]);
  const needs = $derived(sel.filter((a) => a.mode !== 'silent').length);
  const machine = $derived(machineApps.length);
  // One tab stop in the list (the focused row, else the first); arrow keys move within it.
  const tabId = $derived(shown.some((a) => a.id === focused) ? focused : shown[0]?.id);
  const focusApp = $derived(list.find((a) => a.id === focused));

  $effect(() => {
    app.appsStaged = { count: phase === 'queue' ? 0 : sel.length, bytes: phase === 'queue' ? 0 : selBytes };
  });

  const allShown = $derived(shown.length > 0 && shown.every((a) => checked.has(a.id)));
  function toggleAll() {
    if (allShown) shown.forEach((a) => checked.delete(a.id));
    else shown.forEach((a) => checked.add(a.id));
  }
  function toggle(id) {
    checked.has(id) ? checked.delete(id) : checked.add(id);
  }

  async function start() {
    if (starting || phase !== 'review') return; // one click, one run
    starting = true;
    try {
      await api.appsUninstall(order.map((a) => a.id));
      phase = 'queue';
      running = true;
      stopping = false;
      pollNote = '';
      poll();
    } catch (e) {
      toast(errText(e), 'bad');
    } finally {
      starting = false;
    }
  }

  async function stop() {
    if (stopping) return;
    stopping = true;
    try {
      await api.appsCancel();
    } catch (e) {
      stopping = false;
      toast(errText(e), 'bad');
    }
  }

  // A failed status call must not end the polling: the batch is still running in Rust.
  async function poll() {
    clearTimeout(timer);
    let again = true;
    try {
      const [busy, q] = await api.appsQueue();
      queue = q;
      // The batch just ended: what Leftovers and Broken entries listed is now out of date.
      if (running && !busy) app.appsVersion++;
      running = busy;
      pollNote = '';
      again = busy;
    } catch {
      pollNote = "Can't read the queue right now. Still trying; the uninstalls keep running.";
    }
    if (again && !dead) timer = setTimeout(poll, pollNote ? 1500 : 700);
  }
  onDestroy(() => {
    dead = true;
    clearTimeout(timer);
  });

  function closeDialog() {
    if (phase === 'review') phase = 'browse';
    else if (phase === 'queue' && !running) finish();
  }

  async function finish() {
    phase = 'browse';
    pollNote = '';
    const removed = queue.filter((j) => j.state === 'removed');
    const unsure = queue.filter((j) => j.state === 'unconfirmed').length;
    for (const j of removed) checked.delete(j.id);
    queue = [];
    await load(true);
    if (removed.length) toast(`Removed ${plural(removed.length, 'app')} · ${bytes(removed.reduce((s, j) => s + j.bytes, 0))}`, 'good');
    else if (unsure) toast(`${plural(unsure, 'app')} may still be installed. Windows still lists ${unsure === 1 ? 'it' : 'them'}.`);
  }

  const done = $derived(queue.filter((j) => !['queued', 'running'].includes(j.state)).length);
  const freed = $derived(queue.filter((j) => j.state === 'removed').reduce((s, j) => s + j.bytes, 0));
  const removedCount = $derived(queue.filter((j) => j.state === 'removed').length);
  const outcome = $derived(
    freed ? `Freed ${bytes(freed)}` : removedCount ? `Removed ${plural(removedCount, 'app')}` : queue.some((j) => j.state === 'unconfirmed') ? 'No app was confirmed removed' : 'Nothing was removed',
  );
  const size = (a) => (a.bytes ? bytes(a.bytes) : '—'); // 0 means the size isn't known

  const initials = (n) =>
    n
      .replace(/[^\p{L}\p{N} ]/gu, '')
      .split(' ')
      .filter(Boolean)
      .slice(0, 2)
      .map((w) => w[0])
      .join('')
      .toUpperCase();
  // Stable, quiet tile colours from the name.
  const hue = (n) => [...n].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);
  const CONF = ['No record', 'Weak evidence', 'Some evidence', 'Recorded by Windows'];
  const STATE = { queued: 'Waiting', running: 'Running', failed: 'Failed', unconfirmed: 'Not confirmed', cancelled: 'Not run', skipped: 'Skipped' };
</script>

<div class="shell">
<div class="sections" role="tablist" aria-label="Apps" tabindex="-1" onkeydown={sectionKeys}>
  {#each SECTIONS as [id, label]}
    <button role="tab" id="sec-{id}" data-section={id} aria-selected={section === id} aria-controls="pane-{id}" tabindex={section === id ? 0 : -1} class:on={section === id} onclick={() => pick(id)}>{label}</button>
  {/each}
</div>
{#if opened.leftovers}<div class="sub" id="pane-leftovers" role="tabpanel" aria-labelledby="sec-leftovers" hidden={section !== 'leftovers'}><Leftovers /></div>{/if}
{#if opened.broken}<div class="sub" id="pane-broken" role="tabpanel" aria-labelledby="sec-broken" hidden={section !== 'broken'}><BrokenEntries /></div>{/if}
<div class="apps" id="pane-apps" role="tabpanel" aria-labelledby="sec-apps" hidden={section !== 'apps'}>
  <section class="main">
    <header class="mh">
      <div class="title">
        <h2>Apps</h2>
        <span class="muted">{plural(list.length, 'app')} · {bytes(list.reduce((s, a) => s + a.bytes, 0))}</span>
      </div>
      <div class="search">
        <Icon name="search" size={14} />
        <input bind:value={q} placeholder="Filter by name or publisher" aria-label="Filter apps" spellcheck="false" />
      </div>
      <button class="btn subtle icon" onclick={() => load(true)} disabled={loading} aria-label="Refresh" title="Refresh"><Icon name="refresh" size={15} /></button>
    </header>

    {#if tracking && !tracking.userassist_alive}
      <div class="note"><Icon name="info" size={15} /><span>{tracking.note}</span></div>
    {/if}

    <div class="presets" role="tablist">
      {#each PRESETS as [id, label]}
        <button role="tab" aria-selected={preset === id} class:on={preset === id} onclick={() => (preset = id)}>{label}<span class="num">{counts[id] ?? 0}</span></button>
      {/each}
    </div>

    <div class="thead">
      <span><input type="checkbox" class="chk" checked={allShown} onchange={toggleAll} aria-label="Select all shown" /></span>
      {#each [['name', 'App'], ['bytes', 'Size'], ['last_used', 'Last used'], ['installed', 'Installed']] as [k, label]}
        <button class="sort" class:r={k === 'bytes'} class:c-inst={k === 'installed'} onclick={() => sortBy(k)} aria-label="Sort by {label}">
          {label}{#if sort.key === k}<Icon name={sort.dir < 0 ? 'chevD' : 'up'} size={11} />{/if}
        </button>
      {/each}
      <span class="c-rm">Removal</span>
    </div>

    <div class="rows" role="grid" aria-label="Installed apps">
      {#if error}
        <p class="empty bad">{error}</p>
      {:else if loading && !list.length}
        <p class="empty muted">Reading installed programs…</p>
      {/if}
      {#each shown as a (a.id)}
        <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
        <div class="row" class:on={focused === a.id} class:picked={checked.has(a.id)} data-row={a.id} role="row" aria-selected={checked.has(a.id)} tabindex={tabId === a.id ? 0 : -1} onclick={() => (focused = a.id)} onfocus={() => (focused = a.id)} onkeydown={(e) => rowKeys(e, { toggle: () => toggle(a.id), open: () => (focused = a.id), move: (id) => (focused = id) })}>
          <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checked.has(a.id)} onclick={(e) => (e.stopPropagation(), toggle(a.id))} aria-label="Select {a.name}" /></span>
          <span class="nm" role="gridcell">
            <i class="tile" style="--h:{hue(a.name)}">{initials(a.name)}</i>
            <span class="nt">
              <b title={a.name}>{a.name}</b>
              <span class="muted">{a.publisher || '—'}</span>
            </span>
          </span>
          <span role="gridcell" class="num r" title={a.size_source === 'scan' ? 'Measured from your scan' : "The vendor's estimate"}>{size(a)}{#if a.size_source !== 'scan' && a.bytes}<span class="est">est.</span>{/if}</span>
          <span role="gridcell" class="used" title={a.evidence}>
            <span class="conf" aria-label={CONF[a.confidence]}>{#each [1, 2, 3] as k}<i class:on={a.confidence >= k}></i>{/each}</span>
            <span class:stale={a.last_used && a.last_used < nowUnix() - SIX_MONTHS} class:muted={!a.last_used}>{a.last_used ? ago(a.last_used) : 'Unknown'}</span>
          </span>
          <span role="gridcell" class="muted c-inst">{a.installed || '—'}</span>
          <span role="gridcell" class="c-rm">{#if a.mode === 'silent'}<span class="badge accent">Silent</span>{:else}<span class="badge warn">Needs you</span>{/if}</span>
        </div>
      {:else}
        {#if !loading && !error}<p class="empty muted">No apps match.</p>{/if}
      {/each}
    </div>

    <footer class="bar" class:show={sel.length > 0} inert={!sel.length}>
      <span>{#if selBytes}<b class="num">{bytes(selBytes)}</b> <span class="muted">from {plural(sel.length, 'app')}</span>{:else}{plural(sel.length, 'app')}{/if}</span>
      <span class="spacer"></span>
      <button class="btn subtle" onclick={() => checked.clear()}>Clear</button>
      <button class="btn primary" onclick={() => (phase = 'review')}>Uninstall {plural(sel.length, 'app')}</button>
    </footer>
  </section>

  <aside class="inspect">
    {#if focusApp}
      <div class="ih">
        <i class="tile big" style="--h:{hue(focusApp.name)}">{initials(focusApp.name)}</i>
        <div>
          <h4>{focusApp.name}</h4>
          <span class="muted">{focusApp.publisher}{focusApp.version ? ` · ${focusApp.version}` : ''}</span>
        </div>
      </div>
      <dl>
        <dt>Size</dt>
        <dd>{#if focusApp.bytes}{bytes(focusApp.bytes)} <span class="muted">· {focusApp.size_source === 'scan' ? 'measured from your scan' : "vendor's estimate — scan the drive to measure"}</span>{:else}Unknown <span class="muted">· scan the drive to measure</span>{/if}</dd>
        <dt>Last used</dt>
        <dd>{focusApp.last_used ? `${date(focusApp.last_used)} (${ago(focusApp.last_used)})` : 'Unknown'}</dd>
        <dd class="muted small">{focusApp.evidence}</dd>
        <dt>Installed</dt>
        <dd>{focusApp.installed || 'Unknown'} · {focusApp.machine ? 'for everyone on this PC' : 'just for you'}</dd>
        <dt>How it will be removed</dt>
        <dd>{focusApp.method} <span class="muted">({focusApp.kind})</span></dd>
        <dd><code>{focusApp.command}</code></dd>
        {#if focusApp.location}
          <dt>Folder</dt>
          <dd><button class="path num" onclick={() => api.revealPath(focusApp.location).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={12} />{focusApp.location}</button></dd>
        {/if}
      </dl>
    {:else}
      <p class="muted">Select an app to see its size, how sure VibeTree is about when you last used it, and the exact command that will remove it.</p>
      <p class="muted small">Pick several and they're removed one after another. Apps installed just for you go first. Apps installed for everyone follow in one step with a single administrator prompt.</p>
    {/if}
  </aside>
</div>
</div>

{#if phase !== 'browse'}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="un-title" use:modal={{ onclose: closeDialog, canClose: () => !starting && !(phase === 'queue' && running) }}>
      {#if phase === 'review'}
        <h2 id="un-title">Uninstall {plural(sel.length, 'app')}?</h2>
        <p class="muted">They run one at a time{userApps.length && machine ? ', in two steps' : ''}. Each is checked afterwards to confirm it's gone.</p>
        <div class="orders">
          {#if userApps.length}
            <h3>{machine ? 'Step 1 · Just for you' : 'Just for you'}</h3>
            <ol class="order">
              {#each userApps as a, i (a.id)}
                <li>
                  <span class="num muted">{i + 1}</span>
                  <span class="on">{a.name}</span>
                  {#if a.mode === 'silent'}<span class="badge accent">Silent</span>{:else}<span class="badge warn">Needs you</span>{/if}
                  <span class="num muted r">{size(a)}</span>
                </li>
              {/each}
            </ol>
          {/if}
          {#if machineApps.length}
            <h3>{userApps.length ? 'Step 2 · For everyone on this PC, one administrator step' : 'For everyone on this PC, one administrator step'}</h3>
            <ol class="order">
              {#each machineApps as a, i (a.id)}
                <li>
                  <span class="num muted">{userApps.length + i + 1}</span>
                  <span class="on">{a.name}</span>
                  {#if a.mode === 'silent'}<span class="badge accent">Silent</span>{:else}<span class="badge warn">Needs you</span>{/if}
                  <span class="num muted r">{size(a)}</span>
                </li>
              {/each}
            </ol>
          {/if}
        </div>
        {#if userApps.length}<p class="note"><Icon name="info" size={14} />{plural(userApps.length, 'app')} installed just for you {userApps.length === 1 ? 'is' : 'are'} removed{machine ? ' first' : ''}, with no administrator prompt.</p>{/if}
        {#if machine}<p class="note"><Icon name="shield" size={14} />{plural(machine, 'app')} {machine === 1 ? 'is' : 'are'} installed for everyone. {#if app.env?.elevated}{machine === 1 ? 'It is removed' : 'They are removed together'}{userApps.length ? ' after the first step' : ''}.{:else}{userApps.length ? 'After the first step, ' : ''}Windows asks for administrator approval once{machine === 1 ? '' : ' and removes them together'}.{/if}</p>{/if}
        {#if needs}<p class="note"><Icon name="warn" size={14} />{plural(needs, 'app')} {needs === 1 ? 'opens its' : 'open their'} own uninstaller.{#if userApps.length && machine}{' '}Inside each step those go last.{:else if needs < sel.length}{' '}Those go last.{/if}</p>{/if}
        <Responsibility />
        <div class="dlg-actions">
          <button class="btn" disabled={starting} onclick={() => (phase = 'browse')}>Cancel</button>
          <button class="btn primary" disabled={starting} onclick={start}>{starting ? 'Starting…' : 'Start uninstalling'}</button>
        </div>
      {:else}
        <h2 id="un-title">{running ? `Uninstalling ${done + 1 > queue.length ? queue.length : done + 1} of ${queue.length}` : outcome}</h2>
        {#if pollNote}<p class="muted small" role="status">{pollNote}</p>{/if}
        <div class="qbar"><i style="width:{queue.length ? (done / queue.length) * 100 : 0}%"></i></div>
        <div class="queue">
          {#each queue as j (j.id)}
            <div class="job">
              <span class="st {j.state}">
                {#if j.state === 'removed'}<Icon name="check" size={14} />{:else if j.state === 'failed'}<Icon name="warn" size={14} />{:else if j.state === 'unconfirmed'}<Icon name="info" size={14} />{:else if j.state === 'running'}<span class="spin"></span>{:else if j.state === 'cancelled' || j.state === 'skipped'}<Icon name="close" size={12} />{:else}<span class="dot"></span>{/if}
              </span>
              <span class="jn">
                {j.name}
                {#if j.state === 'running' && j.mode !== 'silent'}<span class="muted small">Waiting for you in its uninstaller window</span>{/if}
                {#if j.detail}<span class="muted small">{j.detail}</span>{/if}
              </span>
              <span class="num muted">{j.state === 'removed' ? size(j) : STATE[j.state] ?? j.state}</span>
            </div>
          {/each}
        </div>
        <div class="dlg-actions">
          {#if running}
            <button class="btn" aria-disabled={stopping} onclick={stop}>{stopping ? 'Stopping after this one…' : 'Stop after this one'}</button>
          {:else}
            <button class="btn primary" data-autofocus onclick={finish}>Done</button>
          {/if}
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .shell {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    height: 100%;
  }
  .sections {
    display: flex;
    gap: 4px;
    padding: 8px 16px 0;
    border-bottom: 1px solid var(--stroke);
  }
  .sections button {
    height: 34px;
    padding: 0 12px;
    border: 0;
    border-bottom: 2px solid transparent;
    background: transparent;
    color: var(--text2);
    font-size: 13px;
    margin-bottom: -1px;
  }
  .sections button:hover {
    color: var(--text);
    background: var(--hover);
  }
  .sections button.on {
    color: var(--text);
    border-bottom-color: var(--accent);
    font-weight: 600;
  }
  .sub {
    min-height: 0;
  }
  .sub[hidden],
  .apps[hidden] {
    display: none;
  }
  .apps {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 320px;
    height: 100%;
    min-height: 0;
  }
  @media (max-width: 1240px) {
    .apps {
      grid-template-columns: minmax(0, 1fr) 270px;
    }
  }
  .main {
    container-type: inline-size;
    position: relative;
    display: grid;
    grid-template-rows: auto auto auto 32px 1fr;
    min-height: 0;
  }
  .mh {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 16px 16px 10px;
  }
  .title {
    flex: 1;
    display: flex;
    align-items: baseline;
    gap: 12px;
  }
  h2 {
    margin: 0;
    font: 600 20px/28px var(--display);
  }
  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 260px;
    height: 32px;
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
  .icon {
    width: 32px;
    padding: 0;
    justify-content: center;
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
    margin-top: 1px;
  }
  .presets {
    display: flex;
    gap: 6px;
    padding: 0 16px 10px;
    flex-wrap: wrap;
  }
  .presets button {
    display: flex;
    gap: 8px;
    align-items: center;
    height: 28px;
    padding: 0 12px;
    border-radius: 14px;
    border: 1px solid var(--stroke2);
    background: transparent;
    color: var(--text2);
    font-size: 12px;
  }
  .presets button:hover {
    background: var(--hover);
  }
  .presets button.on {
    background: var(--accent-soft);
    border-color: color-mix(in srgb, var(--accent) 45%, transparent);
    color: var(--text);
  }
  .presets .num {
    color: var(--text3);
    font-size: 11px;
  }
  .thead,
  .row {
    display: grid;
    grid-template-columns: 32px minmax(0, 1fr) 96px 150px 100px 96px;
    gap: 0 10px;
    align-items: center;
    padding: 0 16px 0 8px;
  }
  .thead {
    font-size: 12px;
    color: var(--text3);
    border-top: 1px solid var(--stroke);
    border-bottom: 1px solid var(--stroke);
  }
  .thead > span:first-child,
  .row > span:first-child {
    display: grid;
    place-items: center;
  }
  @container (max-width: 720px) {
    .thead,
    .row {
      grid-template-columns: 32px minmax(0, 1fr) 88px 140px 92px;
    }
    .thead .c-inst,
    .row .c-inst {
      display: none;
    }
  }
  @container (max-width: 560px) {
    .thead,
    .row {
      grid-template-columns: 32px minmax(0, 1fr) 84px 130px;
    }
    .thead .c-rm,
    .row .c-rm {
      display: none;
    }
    .search {
      width: 180px;
    }
  }
  .sort {
    display: flex;
    align-items: center;
    gap: 4px;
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
    padding: 4px 4px 80px;
  }
  .row {
    height: 48px;
    border-radius: 4px;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.on {
    background: var(--sel);
  }
  .nm {
    display: flex;
    gap: 10px;
    align-items: center;
    min-width: 0;
  }
  .tile {
    width: 30px;
    height: 30px;
    border-radius: 6px;
    flex: none;
    display: grid;
    place-items: center;
    font: 600 11px var(--font);
    font-style: normal;
    color: hsl(var(--h) 35% 88%);
    background: hsl(var(--h) 22% 30%);
  }
  .tile.big {
    width: 44px;
    height: 44px;
    font-size: 15px;
    border-radius: 8px;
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
  .est {
    margin-left: 4px;
    font-size: 10px;
    color: var(--text3);
  }
  .used {
    display: flex;
    gap: 10px;
    align-items: center;
  }
  .conf {
    display: flex;
    gap: 2px;
  }
  .conf i {
    width: 4px;
    height: 12px;
    border-radius: 1px;
    background: var(--sel);
  }
  .conf i.on {
    background: var(--accent);
  }
  .stale {
    color: var(--warn);
  }
  .empty {
    padding: 24px 16px;
  }
  .bad {
    color: var(--bad);
  }
  .bar {
    position: absolute;
    left: 12px;
    right: 12px;
    bottom: 12px;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 12px 10px 16px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    transform: translateY(140%);
    transition: transform 0.18s ease-out;
  }
  .bar.show {
    transform: none;
  }
  .bar b {
    font-size: 14px;
    font-weight: 600;
  }
  .spacer {
    flex: 1;
  }
  .inspect {
    border-left: 1px solid var(--stroke);
    padding: 18px 16px;
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .inspect p {
    margin: 0;
  }
  .ih {
    display: flex;
    gap: 12px;
    align-items: center;
  }
  h4 {
    margin: 0;
    font: 600 16px/22px var(--display);
  }
  dl {
    margin: 0;
    display: grid;
    gap: 2px;
  }
  dt {
    font-size: 12px;
    color: var(--text3);
    margin-top: 10px;
  }
  dd {
    margin: 0;
    color: var(--text2);
    word-break: break-word;
  }
  .small {
    font-size: 12px;
  }
  code {
    display: block;
    font-family: var(--mono);
    font-size: 11px;
    padding: 6px 8px;
    border-radius: 4px;
    background: var(--layer2);
    word-break: break-all;
    margin-top: 4px;
  }
  .path {
    display: flex;
    gap: 6px;
    align-items: flex-start;
    text-align: left;
    border: 0;
    background: var(--layer2);
    border-radius: 4px;
    padding: 6px 8px;
    font-size: 11px;
    color: var(--text2);
    word-break: break-all;
  }
  .path:hover {
    background: var(--sel);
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
    width: min(560px, calc(100% - 32px));
    max-height: calc(100% - 64px);
    overflow: auto;
    padding: 24px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    display: grid;
    gap: 14px;
  }
  .dialog h2 {
    font-size: 20px;
  }
  .dialog > p {
    margin: -6px 0 0;
    font-size: 12px;
  }
  .orders {
    max-height: 300px;
    overflow: auto;
    display: grid;
    gap: 6px;
  }
  .orders h3 {
    margin: 6px 0 0;
    font: 600 12px/18px var(--font);
    color: var(--text2);
  }
  .order {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
  }
  .order li {
    display: grid;
    grid-template-columns: 24px 1fr auto 80px;
    gap: 10px;
    align-items: center;
    height: 34px;
    border-bottom: 1px solid var(--stroke);
  }
  p.note {
    margin: 0;
    padding: 0;
    background: none;
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 12px;
    color: var(--text2);
  }
  .dlg-actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .qbar {
    height: 4px;
    border-radius: 2px;
    background: var(--sel);
    overflow: hidden;
  }
  .qbar i {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width 0.3s;
  }
  .queue {
    display: grid;
    max-height: 340px;
    overflow: auto;
  }
  .job {
    display: grid;
    grid-template-columns: 20px 1fr auto;
    gap: 10px;
    align-items: start;
    padding: 8px 0;
    border-bottom: 1px solid var(--stroke);
  }
  .jn {
    display: grid;
  }
  .st {
    display: grid;
    place-items: center;
    height: 18px;
    color: var(--text3);
  }
  .st.removed {
    color: var(--good);
  }
  .st.failed {
    color: var(--bad);
  }
  .st.unconfirmed {
    color: var(--text2);
  }
  .dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--text3);
  }
  .spin {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 2px solid var(--sel);
    border-top-color: var(--accent);
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
