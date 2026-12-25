<script>
  import { untrack } from 'svelte';
  import Icon from '../Icon.svelte';
  import { api, bytes, ago, date } from '../api.js';
  import { app } from '../state.svelte.js';
  import { stageItem, whyNot } from './actions.js';
  import { isMenuKey, onRowMenu, openAtRow } from './menu.js';

  let { focus, version, selected, onselect, onzoom, onmenu } = $props();

  // Earlier scans of this folder, and the one compared against.
  let hist = $state(null); // { entries, bytes } | null while loading
  let off = $state(''); // why there is no history (running as administrator)
  let baseId = $state('');
  let compare = $state(null); // { base, old, new }
  let error = $state('');
  let confirmClear = $state(false);

  // What changed in the focused folder.
  let data = $state(null);
  let spots = $state([]);
  let nodes = $state.raw(new Map()); // id → node, for the rows that still exist: says which can be staged

  const errText = (e) => (typeof e === 'string' ? e : e?.message ?? String(e));
  const when = (t) => {
    const d = new Date(t * 1000);
    const time = d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
    return `${date(t)}, ${time} · ${ago(t)}`;
  };
  const signed = (n) => (n > 0 ? '+' : n < 0 ? '−' : '') + bytes(Math.abs(n));

  let histSeq = 0;
  async function loadHistory() {
    const my = ++histSeq;
    hist = null;
    compare = null;
    data = null;
    spots = [];
    error = '';
    off = '';
    try {
      const h = await api.historyList();
      if (my !== histSeq) return;
      hist = h;
      if (h.entries.length) await pick(h.entries[0].id);
    } catch (e) {
      if (my === histSeq) {
        off = errText(e);
        hist = { entries: [], bytes: 0 };
      }
    }
  }

  let pickSeq = 0;
  async function pick(id) {
    const my = ++pickSeq;
    baseId = id;
    error = '';
    try {
      const c = await api.grewSelect(id);
      if (my === pickSeq) compare = c;
    } catch (e) {
      if (my === pickSeq) {
        compare = null;
        error = errText(e);
      }
    }
  }

  // A new tree (a scan, an opened snapshot) has its own earlier scans.
  $effect(() => {
    void app.summary;
    untrack(loadHistory);
  });

  let grewSeq = 0;
  $effect(() => {
    const f = focus;
    const c = compare;
    void version;
    if (!c) return;
    const my = ++grewSeq;
    api.grewRows(f, 400).then(
      async (r) => {
        if (my !== grewSeq) return;
        data = r;
        const got = await api.nodes(r.rows.filter((x) => x.id != null).map((x) => x.id)).catch(() => []);
        if (my === grewSeq) nodes = new Map(got.map((n) => [n.id, n]));
      },
      (e) => my === grewSeq && ((data = null), (error = errText(e))),
    );
    api.grewHotspots(f, 6).then(
      (s) => my === grewSeq && (spots = s),
      () => my === grewSeq && (spots = []),
    );
  });

  const maxAbs = $derived(data ? Math.max(1, ...data.rows.map((r) => Math.abs(r.delta)), Math.abs(data.other?.delta ?? 0)) : 1);
  const modeNote = $derived.by(() => {
    if (!compare || !app.summary) return '';
    const name = (m) => (m === 'mft' ? 'a fast scan' : 'a folder scan');
    if (compare.base.mode !== app.summary.meta.mode)
      return `The earlier scan was ${name(compare.base.mode)} and this one is ${name(app.summary.meta.mode)}. They can count some system files differently.`;
    if (compare.base.denied !== app.summary.meta.denied) return "The two scans couldn't read the same folders, so some can look new or gone.";
    return '';
  });

  // One tab stop for the list; arrows move the selection, Enter opens a folder.
  const rowId = (id) => `gr-row-${id}`;
  const live = $derived(data ? data.rows.filter((r) => r.id != null) : []);
  const activeId = $derived(live.some((r) => r.id === selected) ? rowId(selected) : undefined);

  async function stage(id, el = null) {
    const n = nodes.get(id);
    if (!n) return;
    const path = await api.pathOf(id).catch(() => null);
    const res = path && stageItem(n, path);
    if (el && res !== 'staged') el.checked = false;
  }

  function menuOnSelected() {
    if (activeId) openAtRow(document.getElementById(activeId), selected, onmenu);
  }

  function onkey(e) {
    if (isMenuKey(e)) return e.preventDefault(), menuOnSelected();
    if (!live.length || e.altKey || e.ctrlKey || e.metaKey) return;
    const i = live.findIndex((r) => r.id === selected);
    const go = (j) => onselect(live[Math.max(0, Math.min(live.length - 1, j))].id);
    switch (e.key) {
      case 'ArrowDown':
        go(i + 1);
        break;
      case 'ArrowUp':
        go(i < 0 ? 0 : i - 1);
        break;
      case 'PageDown':
        go(i + 10);
        break;
      case 'PageUp':
        go(i - 10);
        break;
      case 'Home':
        go(0);
        break;
      case 'End':
        go(live.length - 1);
        break;
      case 'Enter':
        if (i >= 0 && live[i].dir) onzoom(live[i].id);
        break;
      case ' ':
      case 'Delete':
        if (i >= 0) stage(live[i].id);
        break;
      default:
        return;
    }
    e.preventDefault();
  }

  $effect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: 'nearest' });
  });

  async function clearHistory() {
    confirmClear = false;
    try {
      await api.historyClear();
      await loadHistory();
    } catch (e) {
      error = errText(e);
    }
  }
</script>

<div class="grew">
  {#if !hist}
    <p class="muted pad">Looking for earlier scans…</p>
  {:else if off}
    <p class="muted pad">{off}</p>
  {:else if !hist.entries.length}
    <div class="empty">
      <Icon name="clock" size={22} />
      <p><strong>No earlier scan of this folder yet.</strong></p>
      <p class="muted">VibeTree keeps a small record of every scan. Scan this folder again another day to see what grew and what shrank.</p>
    </div>
  {:else}
    <div class="head">
      <label class="base">
        <span class="muted">Compared with</span>
        <select value={baseId} onchange={(e) => pick(e.currentTarget.value)}>
          {#each hist.entries as en (en.id)}
            <option value={en.id}>{when(en.started)}</option>
          {/each}
        </select>
      </label>
      {#if data}
        <span class="total" class:up={data.delta > 0} class:down={data.delta < 0}>{signed(data.delta)}</span>
        <span class="muted small">{data.old == null ? 'New folder' : bytes(data.old)} → {bytes(data.new)}</span>
      {/if}
    </div>
    {#if modeNote}
      <p class="note"><Icon name="info" size={14} />{modeNote}</p>
    {/if}
    {#if error}
      <p class="note bad"><Icon name="warn" size={14} />{error}</p>
    {/if}

    {#if spots.length}
      <section class="spots" aria-label="Where it grew">
        <h4>Where it grew</h4>
        {#each spots as s (s.id)}
          <button class="spot" data-id={s.id} oncontextmenu={(e) => onRowMenu(e, () => openAtRow(e.currentTarget, s.id, onmenu), onmenu)} onclick={() => (s.id === focus ? onselect(s.id) : onzoom(s.id))} title={s.path || 'This folder'}>
            <Icon name="folder" size={14} />
            <span class="sp">{s.path || 'Files directly in this folder'}</span>
            <span class="num up">{signed(s.here)}</span>
          </button>
        {/each}
      </section>
    {/if}

    <div class="thead">
      <span></span><span>Name</span><span class="r">Before</span><span class="r">Now</span><span class="r">Change</span>
    </div>
    <div class="list" role="listbox" aria-label="What changed" aria-activedescendant={activeId} tabindex="0" onkeydown={onkey} oncontextmenu={(e) => onRowMenu(e, menuOnSelected, onmenu)}>
      {#if !data && !error}
        <p class="muted pad">Comparing…</p>
      {:else if data && !data.rows.length && !data.other}
        <p class="muted pad">Nothing here changed.</p>
      {/if}
      {#if data}
        {#each data.rows as r, k (r.id ?? `gone-${k}-${r.name}`)}
          {#if r.id != null}
            <!-- svelte-ignore a11y_click_events_have_key_events (the list handles keys) -->
            <div id={rowId(r.id)} data-id={r.id} class="row" class:sel={r.id === selected} role="option" tabindex="-1" aria-selected={r.id === selected} onclick={() => onselect(r.id)} ondblclick={() => r.dir && onzoom(r.id)}>
              {@render cells(r)}
            </div>
          {:else}
            <div class="row gone" role="option" aria-selected="false" aria-disabled="true">
              {@render cells(r)}
            </div>
          {/if}
        {/each}
        {#if data.other}
          <div class="row gone" role="option" aria-selected="false" aria-disabled="true">
            {@render cells({ ...data.other, name: 'Smaller files and folders' })}
          </div>
        {/if}
      {/if}
    </div>
    <div class="foot muted">
      {#if data}
        <span>{data.same ? `${data.same} unchanged` : ''}{data.same && data.more ? ' · ' : ''}{data.more ? `${data.more} smaller changes not shown` : ''}</span>
      {/if}
      <span class="spacer"></span>
      {#if confirmClear}
        <span>Delete the whole scan history?</span>
        <button class="link" onclick={clearHistory}>Delete</button>
        <button class="link" onclick={() => (confirmClear = false)}>Keep</button>
      {:else}
        <span>History uses {bytes(hist.bytes)}</span>
        <button class="link" onclick={() => (confirmClear = true)}><Icon name="trash" size={13} />Clear history</button>
      {/if}
    </div>
  {/if}
</div>

{#snippet cells(r)}
  {@const n = r.id != null ? nodes.get(r.id) : null}
  {@const why = n ? whyNot(n) : ''}
  <span class="c" title={why || undefined}>
    {#if n}<input type="checkbox" class="chk" tabindex="-1" disabled={!!why} checked={!!app.staged[n.id]} onclick={(e) => (e.stopPropagation(), stage(n.id, e.currentTarget))} aria-label="Stage {r.name}" />{/if}
  </span>
  <span class="name">
    <Icon name={r.dir ? 'folder' : 'file'} size={14} />
    <span class="nm" title={r.name}>{r.name}</span>
    {#if r.old == null}<em class="tag new" title="Not in the earlier scan, or too small to record then">New</em>{:else if r.new == null}<em class="tag">Gone</em>{/if}
  </span>
  <span class="r num muted">{r.old == null ? '—' : bytes(r.old)}</span>
  <span class="r num">{r.new == null ? '—' : bytes(r.new)}</span>
  <span class="r num change" class:up={r.delta > 0} class:down={r.delta < 0}>
    <span class="track"><i style="width:{(Math.abs(r.delta) / maxAbs) * 100}%"></i></span>
    <b>{signed(r.delta)}</b>
  </span>
{/snippet}

<style>
  .grew {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .pad {
    padding: 16px;
  }
  .empty {
    padding: 28px 20px;
    max-width: 420px;
    color: var(--text2);
  }
  .empty p {
    margin: 8px 0 0;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 14px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--stroke);
  }
  .base {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 12px;
  }
  .base select {
    max-width: 260px;
  }
  .total {
    font-size: 18px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .small {
    font-size: 12px;
  }
  .up {
    color: var(--warn);
  }
  .down {
    color: var(--good);
  }
  .note {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    margin: 0;
    padding: 8px 12px;
    font-size: 12px;
    color: var(--text2);
    border-bottom: 1px solid var(--stroke);
  }
  .note.bad {
    color: var(--bad);
  }
  .spots {
    padding: 8px 8px 10px;
    border-bottom: 1px solid var(--stroke);
  }
  h4 {
    margin: 0 4px 4px;
    font-size: 12px;
    font-weight: 600;
    color: var(--text3);
  }
  .spot {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 26px;
    padding: 0 6px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: inherit;
    text-align: left;
  }
  .spot:hover {
    background: var(--hover);
  }
  .sp {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .thead,
  .row {
    display: grid;
    grid-template-columns: 24px minmax(130px, 1fr) 76px 76px 140px;
    gap: 0 8px;
    align-items: center;
    padding: 0 12px 0 0;
  }
  .thead {
    height: 32px;
    flex: none;
    font-size: 12px;
    color: var(--text3);
    border-bottom: 1px solid var(--stroke);
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 0 4px;
  }
  .row {
    height: 30px;
    border-radius: 4px;
  }
  .row:not(.gone):hover {
    background: var(--hover);
  }
  .row.sel {
    background: var(--sel);
  }
  .row.gone {
    color: var(--text2);
  }
  .c {
    display: grid;
    place-items: center;
  }
  .chk:disabled {
    opacity: 0.35;
    pointer-events: none;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tag {
    flex: none;
    font-style: normal;
    font-size: 11px;
    padding: 0 6px;
    border-radius: 8px;
    color: var(--text2);
    background: var(--hover);
  }
  .tag.new {
    color: var(--warn);
    background: color-mix(in srgb, var(--warn) 14%, transparent);
  }
  .r {
    text-align: right;
  }
  .num {
    font-variant-numeric: tabular-nums;
  }
  .change {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 68px;
    gap: 8px;
    align-items: center;
  }
  .track {
    display: flex;
    justify-content: flex-end;
    height: 10px;
  }
  .track i {
    min-width: 2px;
    border-radius: 2px;
    background: currentColor;
    opacity: 0.45;
  }
  .change b {
    font-weight: 600;
  }
  @container (max-width: 520px) {
    .thead,
    .row {
      grid-template-columns: 24px minmax(0, 1fr) 76px 120px;
    }
    .thead span:nth-child(3),
    .row > :nth-child(3) {
      display: none;
    }
  }
  .foot {
    flex: none;
    padding: 10px 12px;
    border-top: 1px solid var(--stroke);
    font-size: 12px;
    display: flex;
    flex-wrap: wrap;
    gap: 6px 12px;
    align-items: center;
  }
  .spacer {
    flex: 1;
  }
  .link {
    display: inline-flex;
    gap: 6px;
    align-items: center;
    border: 0;
    background: transparent;
    color: var(--accent);
    padding: 0;
  }
  .link:hover {
    text-decoration: underline;
  }
</style>
