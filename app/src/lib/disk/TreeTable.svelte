<script>
  // Virtualized folder tree under the current focus. Children come from Rust already
  // sorted by size on disk; only the rows on screen are in the DOM.
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';
  import { api, bytes, count, pct, ago, date, F } from '../api.js';
  import { app } from '../state.svelte.js';
  import { stageItem, whyNot, countsKnown } from './actions.js';
  import { isMenuKey, onRowMenu, openAtRow } from './menu.js';

  // `shown` is false while another tab is in front: this one stays mounted so it keeps what is open.
  let { focus, version, selected, shown = true, onselect, onzoom, onmenu } = $props();

  const ROW = 28;
  const kids = new Map(); // id → { items, total, by, sorted }
  let tickN = $state(0); // bumped when `kids` changes
  const open = new SvelteSet();
  let scroller;
  let scrollTop = $state(0);
  let viewH = $state(400);
  let focusAlloc = $state(0);

  let loadGen = 0;
  async function load(id, limit = 400, gen = loadGen) {
    try {
      const r = await api.children(id, limit);
      if (gen !== loadGen) return null;
      kids.set(id, r);
      tickN++;
      return r;
    } catch {
      if (gen === loadGen && id !== focus) {
        open.delete(id);
        tickN++;
      }
      return null;
    }
  }

  // Reset when focus or the tree changes.
  let lastKey = '';
  let lastTree = -1;
  $effect(() => {
    const tree = app.treeId;
    const key = `${tree}:${focus}:${version}`;
    if (key === lastKey) return;
    const sameFocus = lastKey.startsWith(`${tree}:${focus}:`);
    lastKey = key;
    const gen = ++loadGen;
    kids.clear();
    if (!sameFocus) untrack(() => open.clear());
    tickN++;
    const limit = untrack(pageSize);
    const first = load(focus, limit, gen);
    for (const id of untrack(() => [...open])) load(id, limit, gen);
    if (tree !== lastTree) {
      lastTree = tree;
      first.then(() => expandLargest(gen));
    }
  });

  /** A tree seen for the first time opens along its biggest folders, so the answer is on screen. */
  async function expandLargest(gen) {
    let id = focus;
    for (let level = 0; level < 2 && gen === loadGen; level++) {
      const big = kids.get(id)?.items.find((n) => n.dir && n.kids);
      if (!big) return;
      open.add(big.id);
      if (!kids.has(big.id) && !(await load(big.id, pageSize(), gen))) return;
      id = big.id;
    }
  }

  // Sorting. Rust sends the largest items first, so any other order needs more than the first page.
  const COLS = {
    name: { label: 'Name', up: 'A to Z', down: 'Z to A', first: 1 },
    alloc: { label: 'Size on disk', up: 'smallest first', down: 'largest first', first: -1 },
    files: { label: 'Files', up: 'fewest first', down: 'most first', first: -1 },
    mtime: { label: 'Changed', up: 'oldest first', down: 'newest first', first: -1 },
  };
  let sortBy = $state('alloc');
  let sortDir = $state(-1);
  const bySize = $derived(sortBy === 'alloc' && sortDir === -1);
  const pageSize = () => (bySize ? 400 : 5000);
  const names = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

  function sorted(k) {
    if (bySize) return k.items;
    const by = `${sortBy}${sortDir}`;
    if (k.by !== by) {
      const cmp = sortBy === 'name' ? (a, b) => names.compare(a.name, b.name) : (a, b) => a[sortBy] - b[sortBy];
      k.sorted = [...k.items].sort((a, b) => sortDir * cmp(a, b));
      k.by = by;
    }
    return k.sorted;
  }

  async function sortOn(key) {
    if (sortBy === key) sortDir = -sortDir;
    else {
      sortBy = key;
      sortDir = COLS[key].first;
    }
    for (const [id, k] of kids) if (k.total > k.items.length && k.items.length < pageSize()) load(id, pageSize());
    await tick();
    const i = rows.findIndex((r) => r.kind === 'node' && r.n.id === selected);
    if (i >= 0) scrollInto(i);
    else scroller.scrollTop = 0;
  }

  const rows = $derived.by(() => {
    void tickN;
    const out = [];
    const walk = (id, depth, parentAlloc) => {
      const k = kids.get(id);
      if (!k) {
        if (depth === 0) out.push({ kind: 'loading', depth });
        return;
      }
      for (const n of sorted(k)) {
        out.push({ kind: 'node', n, depth, parentAlloc });
        if (n.dir && open.has(n.id)) {
          if (kids.has(n.id)) walk(n.id, depth + 1, n.alloc);
          else out.push({ kind: 'loading', depth: depth + 1 });
        }
      }
      if (k.total > k.items.length) {
        const shown = k.items.reduce((s, x) => s + x.alloc, 0);
        out.push({ kind: 'more', id, depth, loaded: k.items.length, total: k.total, hidden: k.total - k.items.length, bytes: Math.max(0, (depth === 0 ? focusAlloc : parentAlloc) - shown) });
      }
    };
    walk(focus, 0, focusAlloc);
    return out;
  });

  let allocSeq = 0;
  $effect(() => {
    const f = focus;
    void version;
    const my = ++allocSeq;
    api.node(f).then((n) => my === allocSeq && (focusAlloc = n.alloc), () => my === allocSeq && (focusAlloc = 0));
  });

  const start = $derived(Math.max(0, Math.floor(scrollTop / ROW) - 8));
  const end = $derived(Math.min(rows.length, Math.ceil((scrollTop + viewH) / ROW) + 8));
  const visible = $derived(rows.slice(start, end));
  const rowId = (id) => `tt-row-${id}`;
  // Only a row that is in the DOM can be the active descendant.
  const activeId = $derived(selected != null && visible.some((r) => r.kind === 'node' && r.n.id === selected) ? rowId(selected) : undefined);

  onMount(() => {
    const ro = new ResizeObserver(([e]) => (viewH = e.contentRect.height));
    ro.observe(scroller);
    return () => ro.disconnect();
  });

  function toggle(n) {
    if (!n.dir || n.kids === 0) return;
    if (open.has(n.id)) open.delete(n.id);
    else {
      open.add(n.id);
      if (!kids.has(n.id)) load(n.id, pageSize());
    }
  }

  // Reveal the selection when it was picked elsewhere (map, search, top files).
  let revealed = null;
  $effect(() => {
    const id = selected;
    if (!shown) return;
    // Back from another tab: the same place, unless something else was picked there.
    untrack(() => (scroller.scrollTop = scrollTop));
    if (id === revealed) return;
    revealed = id;
    if (id != null) untrack(() => reveal(id));
  });

  async function reveal(id) {
    const idx = rows.findIndex((r) => r.kind === 'node' && r.n.id === id);
    if (idx >= 0) return scrollInto(idx);
    const chain = await api.ancestors(id).catch(() => []);
    const at = chain.findIndex((a) => a.id === focus);
    if (at < 0) return;
    for (const a of chain.slice(at + 1, -1)) {
      if (!open.has(a.id)) open.add(a.id);
      if (!kids.has(a.id)) await load(a.id, pageSize());
    }
    // Make sure the item itself is listed (it may be past the first 400 of a big folder).
    const parent = chain[chain.length - 2];
    const pk = parent && kids.get(parent.id);
    if (pk && !pk.items.some((x) => x.id === id) && pk.total > pk.items.length) await load(parent.id, pk.total);
    await tick();
    const j = rows.findIndex((r) => r.kind === 'node' && r.n.id === id);
    if (j >= 0) scrollInto(j);
  }

  function scrollInto(i) {
    const top = i * ROW;
    if (top < scroller.scrollTop + ROW) scroller.scrollTop = Math.max(0, top - ROW * 2);
    else if (top > scroller.scrollTop + viewH - ROW * 2) scroller.scrollTop = top - viewH + ROW * 3;
  }

  async function path(n) {
    return api.pathOf(n.id);
  }

  async function stage(n, el = null) {
    const res = stageItem(n, await path(n));
    if (el && res !== 'staged') el.checked = false;
  }

  async function menuOnSelected() {
    if (selected == null) return;
    await reveal(selected);
    await tick();
    openAtRow(document.getElementById(rowId(selected)), selected, onmenu);
  }

  function onkey(e) {
    if (isMenuKey(e)) return e.preventDefault(), menuOnSelected();
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const nodes = rows.filter((r) => r.kind === 'node');
    const i = nodes.findIndex((r) => r.n.id === selected);
    const cur = nodes[i]?.n;
    const go = (j) => {
      const r = nodes[Math.max(0, Math.min(nodes.length - 1, j))];
      if (r) onselect(r.n.id);
    };
    switch (e.key) {
      case 'ArrowDown':
        go(i + 1);
        break;
      case 'ArrowUp':
        go(i < 0 ? 0 : i - 1);
        break;
      case 'PageDown':
        go(i + Math.floor(viewH / ROW));
        break;
      case 'PageUp':
        go(i - Math.floor(viewH / ROW));
        break;
      case 'Home':
        go(0);
        break;
      case 'End':
        go(nodes.length - 1);
        break;
      case 'ArrowRight':
        if (cur?.dir && !open.has(cur.id)) toggle(cur);
        else go(i + 1);
        break;
      case 'ArrowLeft':
        if (cur?.dir && open.has(cur.id)) toggle(cur);
        else if (cur?.parent != null && cur.parent !== focus) onselect(cur.parent);
        break;
      case 'Enter':
        if (cur?.dir) onzoom(cur.id);
        break;
      case ' ':
      case 'Delete':
        if (cur) stage(cur);
        break;
      default:
        return;
    }
    e.preventDefault();
  }

  function flagsText(f) {
    const t = [];
    if (f & F.CLOUD) t.push('Online-only');
    if (f & F.COMPRESSED) t.push('Compressed');
    if (f & F.REPARSE) t.push('Link');
    if (f & F.DENIED) t.push("Couldn't read");
    return t.join(' · ');
  }
</script>

<div class="table">
  <div class="thead" class:nofiles={!countsKnown()} role="group" aria-label="Sort folders and files">
    <span></span>
    {@render head('name', '')}
    <span class="r">% of parent</span>
    {@render head('alloc', 'r')}
    {@render head('files', 'r c-files')}
    {@render head('mtime', 'r c-chg')}
  </div>
  <div
    class="scroller"
    class:nofiles={!countsKnown()}
    bind:this={scroller}
    onscroll={() => shown && (scrollTop = scroller.scrollTop)}
    tabindex="0"
    role="tree"
    aria-label="Folders and files"
    aria-activedescendant={activeId}
    onkeydown={onkey}
    oncontextmenu={(e) => onRowMenu(e, menuOnSelected, onmenu)}
  >
    <div class="space" style="height:{rows.length * ROW}px">
      {#each visible as r, k (r.kind === 'node' ? r.n.id : `${r.kind}${start + k}`)}
        {@const top = (start + k) * ROW}
        {#if r.kind === 'node'}
          {@const n = r.n}
          {@const share = pct(n.alloc, r.parentAlloc)}
          {@const why = whyNot(n)}
          <!-- svelte-ignore a11y_click_events_have_key_events (the tree handles keys) -->
          <div
            id={rowId(n.id)}
            data-id={n.id}
            class="row"
            class:sel={n.id === selected}
            class:staged={app.staged[n.id]}
            style="transform:translateY({top}px)"
            role="treeitem"
            aria-selected={n.id === selected}
            aria-expanded={n.dir && n.kids ? open.has(n.id) : undefined}
            aria-level={r.depth + 1}
            tabindex="-1"
            onclick={() => onselect(n.id)}
            ondblclick={() => (n.dir ? onzoom(n.id) : null)}
          >
            <span class="stage-col" title={why || undefined}>
              <input type="checkbox" class="chk" disabled={!!why} checked={!!app.staged[n.id]} onclick={(e) => (e.stopPropagation(), stage(n, e.currentTarget))} aria-label="Stage {n.name} for the Recycle Bin" tabindex="-1" />
            </span>
            <span class="name" style="padding-left:{r.depth * 14}px">
              <button class="tw" class:hide={!n.dir || !n.kids} onclick={(e) => (e.stopPropagation(), toggle(n))} tabindex="-1" aria-label={open.has(n.id) ? 'Collapse' : 'Expand'}>
                <Icon name={open.has(n.id) ? 'chevD' : 'chevR'} size={12} />
              </button>
              <span class="ico" class:dir={n.dir}><Icon name={n.dir ? 'folder' : 'file'} size={15} /></span>
              <span class="label" title={flagsText(n.flags) || n.name}>{n.name}</span>
              {#if n.flags & (F.CLOUD | F.DENIED | F.REPARSE)}<span class="flag">{flagsText(n.flags)}</span>{/if}
            </span>
            <span class="share"><i style="width:{share}%"></i><b class="num">{share === 0 ? '0' : share >= 0.1 ? share.toFixed(1) : '<0.1'}%</b></span>
            <span class="r num">{bytes(n.alloc)}</span>
            <span class="r num muted c-files">{n.dir ? count(n.files) : ''}</span>
            <span class="r muted c-chg" title={date(n.mtime)}>{ago(n.mtime)}</span>
          </div>
        {:else if r.kind === 'more'}
          <div class="row more" style="transform:translateY({top}px)">
            <span></span>
            <span class="name" style="padding-left:{r.depth * 14 + 22}px">
              <button class="link" onclick={() => load(r.id, Math.min(r.loaded + 400, Math.max(r.total, 50000)))}>Show {count(r.hidden)} more items{bySize ? '' : ', all smaller than these'}</button>
            </span>
            <span></span>
            <span class="r num muted">{bytes(r.bytes)}</span>
            <span class="c-files"></span><span class="c-chg"></span>
          </div>
        {:else}
          <div class="row" style="transform:translateY({top}px)">
            <span></span><span class="name muted" style="padding-left:{r.depth * 14 + 22}px">Loading…</span>
          </div>
        {/if}
      {/each}
    </div>
  </div>
</div>

{#snippet head(key, cls)}
  {@const c = COLS[key]}
  {@const on = sortBy === key}
  {@const order = sortDir > 0 ? c.up : c.down}
  <button class="th {cls}" class:on onclick={() => sortOn(key)} aria-label={on ? `${c.label}, sorted ${order}` : `Sort by ${c.label.toLowerCase()}`} title={on ? `Sorted ${order}` : undefined}>
    {#if on}<i class:asc={sortDir > 0}><Icon name="chevD" size={10} /></i>{/if}<span>{c.label}</span>
  </button>
{/snippet}

<style>
  .table {
    container-type: inline-size;
    display: grid;
    grid-template-rows: 32px 1fr;
    height: 100%;
    min-height: 0;
  }
  .thead,
  .row {
    display: grid;
    grid-template-columns: 28px minmax(0, 1fr) 84px 84px 64px 88px;
    align-items: center;
    gap: 0 8px;
    padding-right: 12px;
  }
  .thead {
    font-size: 12px;
    color: var(--text3);
    border-bottom: 1px solid var(--stroke);
  }
  .r {
    text-align: right;
  }
  .th {
    display: flex;
    align-items: center;
    gap: 3px;
    min-width: 0;
    height: 24px;
    padding: 0;
    border: 0;
    border-radius: 3px;
    background: transparent;
    color: inherit;
    white-space: nowrap;
  }
  .th.r {
    justify-content: flex-end;
  }
  .th:hover,
  .th.on {
    color: var(--text);
  }
  .th i {
    display: grid;
  }
  .th i.asc {
    transform: rotate(180deg);
  }
  @container (min-width: 560.01px) {
    .nofiles.thead,
    .nofiles .row {
      grid-template-columns: 28px minmax(0, 1fr) 84px 84px 88px;
    }
  }
  .nofiles .c-files {
    display: none;
  }
  /* Narrow pane: drop the least useful columns before the name gets squeezed. */
  @container (max-width: 560px) {
    .thead,
    .row {
      grid-template-columns: 28px minmax(0, 1fr) 76px 80px 88px;
    }
    .c-files {
      display: none;
    }
  }
  @container (max-width: 500px) {
    .thead,
    .row {
      grid-template-columns: 28px minmax(0, 1fr) 64px 76px;
    }
    .c-chg {
      display: none;
    }
  }
  .scroller {
    overflow-y: auto;
    overflow-x: hidden;
    outline: none;
    position: relative;
  }
  .scroller:focus-visible {
    box-shadow: inset 0 0 0 2px var(--accent);
  }
  .space {
    position: relative;
  }
  .row {
    position: absolute;
    left: 0;
    right: 0;
    height: 28px;
    border-radius: 4px;
    margin: 0 4px;
    white-space: nowrap;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.sel {
    background: var(--sel);
  }
  .row.sel::before {
    content: '';
    position: absolute;
    left: 0;
    top: 7px;
    width: 3px;
    height: 14px;
    border-radius: 2px;
    background: var(--accent);
  }
  .row.staged .label {
    text-decoration: line-through;
    text-decoration-color: var(--text3);
    color: var(--text2);
  }
  .stage-col {
    display: grid;
    place-items: center;
    opacity: 0;
  }
  /* Off, and out of the way: a click lands on the row, whose details say why. */
  .chk:disabled {
    opacity: 0.35;
    pointer-events: none;
  }
  .row:hover .stage-col,
  .row.sel .stage-col,
  .row.staged .stage-col {
    opacity: 1;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .tw {
    width: 20px;
    height: 20px;
    border: 0;
    background: transparent;
    color: var(--text3);
    display: grid;
    place-items: center;
    border-radius: 3px;
    flex: none;
  }
  .tw:hover {
    background: var(--hover);
    color: var(--text);
  }
  .tw.hide {
    visibility: hidden;
  }
  .ico {
    color: var(--text3);
    display: grid;
  }
  .ico.dir {
    color: #d8b26a;
  }
  .label {
    overflow: hidden;
    text-overflow: ellipsis;
    margin-left: 4px;
  }
  .flag {
    font-size: 11px;
    color: var(--text3);
    margin-left: 6px;
  }
  .share {
    position: relative;
    height: 18px;
    display: flex;
    align-items: center;
    justify-content: flex-end;
  }
  .share i {
    position: absolute;
    left: 0;
    top: 3px;
    height: 12px;
    border-radius: 2px;
    background: var(--accent-soft);
    border-left: 2px solid var(--accent);
  }
  .share b {
    position: relative;
    font-weight: 400;
    color: var(--text2);
  }
  .more .link {
    border: 0;
    background: transparent;
    color: var(--accent);
    padding: 0;
  }
  .more .link:hover {
    text-decoration: underline;
  }
</style>
