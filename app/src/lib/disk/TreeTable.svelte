<script>
  // Virtualized folder tree under the current focus. Children come from Rust already
  // sorted by size on disk; only the rows on screen are in the DOM.
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';
  import { api, bytes, count, pct, ago, date, F } from '../api.js';
  import { app, toggleStage } from '../state.svelte.js';

  let { focus, version, selected, onselect, onzoom } = $props();

  const ROW = 28;
  const kids = new Map(); // id → { items, total }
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
  $effect(() => {
    const key = `${focus}:${version}`;
    if (key === lastKey) return;
    const sameFocus = lastKey.startsWith(`${focus}:`);
    lastKey = key;
    const gen = ++loadGen;
    kids.clear();
    if (!sameFocus) untrack(() => open.clear());
    tickN++;
    load(focus, 400, gen);
    for (const id of untrack(() => [...open])) load(id, 400, gen);
  });

  const rows = $derived.by(() => {
    void tickN;
    const out = [];
    const walk = (id, depth, parentAlloc) => {
      const k = kids.get(id);
      if (!k) {
        if (depth === 0) out.push({ kind: 'loading', depth });
        return;
      }
      for (const n of k.items) {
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
      if (!kids.has(n.id)) load(n.id);
    }
  }

  // Reveal the selection when it was picked elsewhere (map, search, top files).
  $effect(() => {
    const id = selected;
    if (id == null) return;
    untrack(() => reveal(id));
  });

  async function reveal(id) {
    const idx = rows.findIndex((r) => r.kind === 'node' && r.n.id === id);
    if (idx >= 0) return scrollInto(idx);
    const chain = await api.ancestors(id);
    const at = chain.findIndex((a) => a.id === focus);
    if (at < 0) return;
    for (const a of chain.slice(at + 1, -1)) {
      if (!open.has(a.id)) open.add(a.id);
      if (!kids.has(a.id)) await load(a.id);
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
    const res = toggleStage(n, await path(n));
    if (el && res === 'covered') el.checked = false;
  }

  function onkey(e) {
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
  <div class="thead" role="row">
    <span></span>
    <span>Name</span>
    <span class="r">% of parent</span>
    <span class="r">Size on disk</span>
    <span class="r c-files">Files</span>
    <span class="r c-chg">Changed</span>
  </div>
  <div
    class="scroller"
    bind:this={scroller}
    onscroll={() => (scrollTop = scroller.scrollTop)}
    tabindex="0"
    role="tree"
    aria-label="Folders and files"
    aria-activedescendant={activeId}
    onkeydown={onkey}
  >
    <div class="space" style="height:{rows.length * ROW}px">
      {#each visible as r, k (r.kind === 'node' ? r.n.id : `${r.kind}${start + k}`)}
        {@const top = (start + k) * ROW}
        {#if r.kind === 'node'}
          {@const n = r.n}
          {@const share = pct(n.alloc, r.parentAlloc)}
          <!-- svelte-ignore a11y_click_events_have_key_events (the tree handles keys) -->
          <div
            id={rowId(n.id)}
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
            <span class="stage-col">
              <input type="checkbox" class="chk" checked={!!app.staged[n.id]} onclick={(e) => (e.stopPropagation(), stage(n, e.currentTarget))} aria-label="Stage {n.name} for the Recycle Bin" tabindex="-1" />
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
              <button class="link" onclick={() => load(r.id, Math.min(r.loaded + 400, Math.max(r.total, 50000)))}>Show {count(r.hidden)} more items</button>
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
