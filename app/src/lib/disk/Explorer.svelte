<script>
  import Responsibility from '../Responsibility.svelte';
  import { save } from '@tauri-apps/plugin-dialog';
  import Icon from '../Icon.svelte';
  import TreeTable from './TreeTable.svelte';
  import Grew from './Grew.svelte';
  import Dupes from './Dupes.svelte';
  import Treemap from './Treemap.svelte';
  import TopFiles from './TopFiles.svelte';
  import Types from './Types.svelte';
  import ContextMenu from './ContextMenu.svelte';
  import { whyNot, stageItem, reveal, terminal, copyPath, rescan, countsKnown, READ_ONLY } from './actions.js';
  import { api, inTauri, bytes, count, date, ago, nowUnix, pct, plural, errText, F } from '../api.js';
  import { app, toast, refreshTreeAfterDelete } from '../state.svelte.js';
  import { modalOpen, inFormControl, modal } from '../a11y.js';

  let { onnewscan, shown = true } = $props();

  const TABS = [
    ['tree', 'Folders'],
    ['top', 'Largest files'],
    ['types', 'Types & age'],
    ['grew', 'What grew'],
    ['dupes', 'Duplicates'],
  ];
  let tab = $state('tree');
  let lens = $state('type');
  let depth = $state(4);
  let split = $state(46); // % width of the list pane
  const MIN_SPLIT = 28;
  const MAX_SPLIT = 70;
  const setSplit = (v) => (split = Math.max(MIN_SPLIT, Math.min(MAX_SPLIT, v)));

  const saved = $derived(app.summary?.saved);
  const why = $derived(sel ? whyNot(sel) : '');

  /** "20 minutes ago" on the day itself, then whole days. */
  function since(unix) {
    const s = nowUnix() - unix;
    if (s < 0 || s >= 86400) return ago(unix).toLowerCase();
    if (s < 90) return 'a moment ago';
    return s < 5400 ? `${Math.round(s / 60)} minutes ago` : `${plural(Math.round(s / 3600), 'hour')} ago`;
  }

  // Breadcrumbs for the focus.
  let crumbs = $state([]);
  let crumbSeq = 0;
  $effect(() => {
    const f = app.focus;
    void app.version;
    const my = ++crumbSeq;
    api.ancestors(f).then((c) => my === crumbSeq && (crumbs = c), () => my === crumbSeq && (crumbs = []));
  });

  // Selected item details.
  let sel = $state(null);
  let selPath = $state('');
  let selSeq = 0;
  $effect(() => {
    const id = app.selected;
    void app.version;
    const my = ++selSeq;
    if (id == null) {
      sel = null;
      return;
    }
    Promise.all([api.node(id), api.pathOf(id)])
      .then(([n, p]) => {
        if (my === selSeq) {
          sel = n;
          selPath = p;
        }
      })
      .catch(() => {
        if (my === selSeq) sel = null;
      });
  });

  const focusNode = $derived(crumbs[crumbs.length - 1]);

  let uncompBusy = $state(false);
  let uncompAsk = $state(null); // { id, name, path, files, alloc, size } waiting for confirmation
  function askUncompress() {
    if (!sel || !sel.dir || uncompBusy || app.scanning) return;
    uncompAsk = { id: sel.id, name: sel.name, path: selPath, files: sel.files, alloc: sel.alloc, size: sel.size };
  }
  async function uncompressSel() {
    const a = uncompAsk;
    uncompAsk = null;
    if (!a || uncompBusy || app.scanning) return;
    uncompBusy = true;
    try {
      const r = await api.uncompressFolder({ id: a.id, path: a.path });
      toast(`Uncompressed ${count(r.done)} files in ${a.name}.`, 'good');
      await refreshTreeAfterDelete();
    } catch (e) {
      toast(errText(e), 'bad');
    } finally {
      uncompBusy = false;
    }
  }

  function zoom(id) {
    app.focus = id;
  }
  function select(id) {
    app.selected = id;
  }
  function up() {
    if (crumbs.length > 1) {
      app.selected = app.focus;
      app.focus = crumbs[crumbs.length - 2].id;
    }
  }

  // ---------- the right-click menu ----------
  let menu = $state(null); // { x, y, node, path }
  // Its item belongs to the tree it was opened on.
  $effect(() => {
    void app.version;
    menu = null;
  });
  async function openMenu(id, x, y) {
    select(id);
    try {
      const [node, path] = await Promise.all([api.node(id), api.pathOf(id)]);
      menu = { x, y, node, path };
    } catch (e) {
      toast(errText(e), 'bad');
    }
  }
  function menuItems({ node: n, path }) {
    const items = [];
    if (n.dir && n.id !== app.focus) items.push({ label: 'Open here', icon: 'zoom', run: () => zoom(n.id) });
    if (!n.dir && n.parent != null && n.parent !== app.focus) items.push({ label: 'Open its folder here', icon: 'zoom', run: () => zoom(n.parent) });
    items.push({ label: 'Show in Explorer', icon: 'open', run: () => reveal(n.id) });
    items.push({ label: 'Copy path', icon: 'copy', run: () => copyPath(path) });
    if (n.dir) items.push({ label: 'Open terminal', icon: 'terminal', run: () => terminal(n.id) });
    items.push(null, { label: app.staged[n.id] ? 'Unstage' : 'Stage to reclaim', icon: 'tray', why: whyNot(n), run: () => stageItem(n, path) });
    return items;
  }

  // ---------- keyboard ----------
  let tabBar;
  function onTabKey(e) {
    const i = TABS.findIndex(([id]) => id === tab);
    let j;
    if (e.key === 'ArrowRight') j = (i + 1) % TABS.length;
    else if (e.key === 'ArrowLeft') j = (i + TABS.length - 1) % TABS.length;
    else if (e.key === 'Home') j = 0;
    else if (e.key === 'End') j = TABS.length - 1;
    else return;
    e.preventDefault();
    tab = TABS[j][0];
    tabBar.children[j].focus();
  }
  $effect(() => {
    const i = TABS.findIndex(([id]) => id === tab);
    tabBar?.children[i]?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });

  function onSplitKey(e) {
    if (e.key === 'ArrowLeft') setSplit(split - 2);
    else if (e.key === 'ArrowRight') setSplit(split + 2);
    else if (e.key === 'Home') setSplit(MIN_SPLIT);
    else if (e.key === 'End') setSplit(MAX_SPLIT);
    else return;
    e.preventDefault();
  }

  function onkey(e) {
    // This view stays mounted while hidden, and Backspace belongs to text fields and buttons.
    if (!shown || menu || app.view !== 'disk' || modalOpen() || inFormControl(e)) return;
    if ((e.key === 'Backspace' || (e.altKey && e.key === 'ArrowUp')) && crumbs.length > 1) {
      e.preventDefault();
      up();
    }
  }

  async function saveSnapshot() {
    if (!inTauri) return toast('Saving needs the desktop app');
    const root = app.summary.meta.root_path.replace(/[\\/:]+/g, '_').replace(/_+$/, '');
    const p = await save({ title: 'Save this scan', defaultPath: `VibeTree ${root} ${new Date().toISOString().slice(0, 10)}.vts`, filters: [{ name: 'VibeTree scan', extensions: ['vts'] }] });
    if (!p) return;
    try {
      await api.saveSnapshot(p);
      toast('Scan saved. Open it any time without scanning again.', 'good');
    } catch (e) {
      toast(errText(e), 'bad');
    }
  }

  // Splitter drag.
  let body;
  function dragStart(e) {
    e.preventDefault();
    const b = body.getBoundingClientRect();
    const move = (ev) => setSplit(((ev.clientX - b.left) / b.width) * 100);
    const stop = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', stop);
      window.removeEventListener('pointercancel', stop);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', stop);
    window.addEventListener('pointercancel', stop);
  }

  function flagBadges(f) {
    const out = [];
    if (f & F.HIDDEN) out.push('Hidden');
    if (f & F.SYSTEM) out.push('System');
    if (f & F.CLOUD) out.push('Online-only (OneDrive)');
    if (f & F.COMPRESSED) out.push('Compressed');
    if (f & F.SPARSE) out.push('Sparse');
    if (f & F.REPARSE) out.push('Link — not followed');
    if (f & F.LINK_ALIAS) out.push('Hard link, counted once');
    if (f & F.DENIED) out.push("Couldn't read inside");
    return out;
  }
</script>

<svelte:window onkeydown={onkey} />

<div class="explorer">
  <div class="toolbar">
    <button class="btn subtle icon" onclick={up} disabled={crumbs.length < 2} aria-label="Up one level" title="Up one level (Backspace)"><Icon name="up" size={16} /></button>
    <nav class="crumbs" aria-label="Current folder">
      {#each crumbs as c, i (c.id)}
        {#if i}<Icon name="chevR" size={12} />{/if}
        <button class="crumb" class:cur={i === crumbs.length - 1} onclick={() => zoom(c.id)}>{c.name}</button>
      {/each}
      {#if focusNode}<span class="num muted total">{bytes(focusNode.alloc)}{countsKnown() ? ` · ${plural(focusNode.files, 'file')}` : ''}</span>{/if}
    </nav>
    <div class="seg" role="radiogroup" aria-label="Colour blocks by">
      <button role="radio" aria-checked={lens === 'type'} class:on={lens === 'type'} onclick={() => (lens = 'type')}>Type</button>
      <button role="radio" aria-checked={lens === 'age'} class:on={lens === 'age'} onclick={() => (lens = 'age')}>Age</button>
    </div>
    <label class="depth" title="How many folder levels the map opens">
      <span class="muted">Levels</span>
      <select bind:value={depth}>
        {#each [1, 2, 3, 4, 5, 6] as d}<option value={d}>{d}</option>{/each}
      </select>
    </label>
    <span title={saved === 'recent' ? 'This scan has no small files. Scan again to save a full one' : 'Save this scan'}>
      <button class="btn subtle icon" onclick={saveSnapshot} disabled={saved === 'recent'} aria-label="Save this scan"><Icon name="save" size={16} /></button>
    </span>
    <button class="btn subtle icon" onclick={rescan} aria-label="Scan again" title="Scan again"><Icon name="refresh" size={16} /></button>
    <button class="btn small" onclick={onnewscan}>New scan</button>
  </div>

  {#if app.scanError}
    <div class="banner" role="alert">
      <Icon name="warn" size={16} />
      <span>{app.scanError}</span>
      <button class="btn subtle icon" onclick={() => (app.scanError = '')} aria-label="Dismiss"><Icon name="close" size={14} /></button>
    </div>
  {/if}

  {#if saved}
    {@const at = app.summary.meta.started}
    <div class="banner saved" role="status">
      <Icon name="clock" size={16} />
      <span title={date(at)}>
        {#if saved === 'recent'}From {since(at)}. Small files are left out, and nothing can be removed until you scan again.{:else}A saved scan from {since(at)}. Nothing can be removed until you scan again.{/if}
      </span>
      <button class="btn primary small" onclick={rescan}>Scan again</button>
    </div>
  {/if}

  <div class="body" bind:this={body} style="grid-template-columns:{split}% 6px 1fr">
    <section class="left">
      <div class="tabwrap">
        <!-- svelte-ignore a11y_interactive_supports_focus (the tabs inside take focus) -->
        <div class="tabs" role="tablist" aria-label="Lists" bind:this={tabBar} onkeydown={onTabKey}>
          {#each TABS as [id, label] (id)}
            <button role="tab" id="disk-tab-{id}" aria-controls="disk-tabpanel" tabindex={tab === id ? 0 : -1} aria-selected={tab === id} class:on={tab === id} onclick={() => (tab = id)}>{label}</button>
          {/each}
        </div>
      </div>
      <div class="tabbody" id="disk-tabpanel" role="tabpanel" aria-labelledby="disk-tab-{tab}">
        <div class="folders" hidden={tab !== 'tree'}>
          <TreeTable focus={app.focus} version={app.version} selected={app.selected} shown={shown && tab === 'tree'} onselect={select} onzoom={zoom} onmenu={openMenu} />
        </div>
        {#if tab === 'top'}
          <TopFiles focus={app.focus} version={app.version} selected={app.selected} onselect={select} onmenu={openMenu} />
        {:else if tab === 'grew'}
          <Grew focus={app.focus} version={app.version} selected={app.selected} onselect={select} onzoom={zoom} onmenu={openMenu} />
        {:else if tab === 'dupes'}
          <Dupes focus={app.focus} version={app.version} selected={app.selected} onselect={select} onmenu={openMenu} />
        {:else if tab === 'types'}
          <Types focus={app.focus} version={app.version} selected={app.selected} onselect={select} onmenu={openMenu} />
        {/if}
      </div>
    </section>

    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (a separator that moves is a control) -->
    <div
      class="splitter"
      role="separator"
      tabindex="0"
      aria-orientation="vertical"
      aria-label="Width of the list"
      aria-valuenow={Math.round(split)}
      aria-valuemin={MIN_SPLIT}
      aria-valuemax={MAX_SPLIT}
      onpointerdown={dragStart}
      onkeydown={onSplitKey}
    ></div>

    <section class="right">
      <div class="map">
        <Treemap focus={app.focus} {lens} {depth} version={app.version} selected={app.selected} onselect={select} onzoom={zoom} onmenu={openMenu} />
      </div>
      <div class="inspector" aria-live="polite">
        {#if sel}
          <span class="ins-ico" class:dir={sel.dir}><Icon name={sel.dir ? 'folder' : 'file'} size={22} /></span>
          <div class="ins-title">
            <b title={sel.name}>{sel.name}</b>
            {#each flagBadges(sel.flags) as f}<span class="badge">{f}</span>{/each}
          </div>
          <div class="ins-actions">
            {#if sel.dir && sel.id !== app.focus}<button class="btn small" onclick={() => zoom(sel.id)} title="Zoom in"><Icon name="zoom" size={14} /><span class="al">Zoom in</span></button>{/if}
            <button class="btn small" onclick={() => reveal(sel.id)} title="Show in Explorer"><Icon name="open" size={14} /><span class="al">Show in Explorer</span></button>
            <button class="btn small" onclick={() => terminal(sel.id)} title="Open a terminal here"><Icon name="terminal" size={14} /><span class="al">Terminal</span></button>
            {#if sel.dir && sel.id !== 0 && (sel.flags & (F.COMPRESSED | F.WOF))}
              <span title={saved ? READ_ONLY : 'Turn off compression for the files in this folder'}>
                <button class="btn small" disabled={uncompBusy || !!app.scanning || !!saved} onclick={askUncompress}>{uncompBusy ? 'Uncompressing…' : 'Uncompress'}</button>
              </span>
            {/if}
            {#if sel.id !== 0}
              {@const act = app.staged[sel.id] ? 'Unstage' : 'Stage to reclaim'}
              <span title={why || act}>
                <button class="btn small" class:primary={!app.staged[sel.id]} disabled={!!why} onclick={() => stageItem(sel, selPath)} aria-label={act} aria-describedby={why ? 'ins-why' : undefined}>
                  <Icon name="tray" size={14} /><span class="al">{act}</span>
                </button>
              </span>
            {/if}
          </div>
          <div class="ins-path num" title={selPath}>{selPath}</div>
          <div class="ins-facts muted">
            <span><b class="num">{bytes(sel.alloc)}</b> on disk</span>
            {#if sel.size !== sel.alloc}<span>{bytes(sel.size)} of data</span>{/if}
            {#if sel.dir && countsKnown()}<span>{plural(sel.files, 'file')}</span>{/if}
            {#if focusNode && sel.id !== focusNode.id}<span>{pct(sel.alloc, focusNode.alloc).toFixed(1)}% of {focusNode.name}</span>{/if}
            <span>Changed {date(sel.mtime)}</span>
          </div>
          {#if why && sel.id !== 0}<div class="ins-why" id="ins-why" title={why}><Icon name="shield" size={13} /><span>Can't be staged. {why}.</span></div>{/if}
        {:else}
          <p class="muted hint">Click a block or a row to see what it is. Double-click a folder to zoom in, Backspace to go back up.</p>
        {/if}
      </div>
    </section>
  </div>
</div>

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} label="Actions for {menu.node.name}" items={menuItems(menu)} onclose={() => (menu = null)} />
{/if}

{#if uncompAsk}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="unc-title" use:modal={{ onclose: () => (uncompAsk = null) }}>
      <h2 id="unc-title">Uncompress {uncompAsk.name}?</h2>
      <p class="num">{uncompAsk.path}</p>
      <p>
        The files in this folder will be expanded to their full size, so it can need a lot of free space
        (up to about {bytes(Math.max(uncompAsk.size - uncompAsk.alloc, 0))} more than it uses now). With {count(uncompAsk.files)} files this can take a long time.
      </p>
      <Responsibility />
      <div class="dlg-actions">
        <button class="btn" data-autofocus onclick={() => (uncompAsk = null)}>Cancel</button>
        <button class="btn primary" onclick={uncompressSel}>Uncompress</button>
      </div>
    </div>
  </div>
{/if}

<style>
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
    word-break: break-all;
  }
  .dialog h2 {
    margin: 0;
    font-size: 16px;
  }
  .dialog p {
    margin: 0;
    font-size: 12px;
    word-break: normal;
  }
  .dialog p.num {
    word-break: break-all;
  }
  .dlg-actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .explorer {
    display: flex;
    flex-direction: column;
    height: 100%;
  }
  .toolbar {
    flex: none;
    height: 52px;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 12px 0 10px;
    border-bottom: 1px solid var(--stroke);
  }
  .icon {
    width: 32px;
    padding: 0;
    justify-content: center;
  }
  .crumbs {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 2px;
    min-width: 0;
    overflow: hidden;
    color: var(--text3);
  }
  .crumb {
    border: 0;
    background: transparent;
    color: var(--text2);
    padding: 4px 6px;
    border-radius: 4px;
    white-space: nowrap;
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    flex-shrink: 1;
  }
  .crumb:hover {
    background: var(--hover);
    color: var(--text);
  }
  .crumb.cur {
    color: var(--text);
    font-weight: 600;
    flex-shrink: 0;
  }
  .total {
    margin-left: 10px;
    white-space: nowrap;
  }
  .seg {
    display: flex;
    padding: 2px;
    border-radius: 6px;
    background: var(--layer2);
    border: 1px solid var(--stroke);
  }
  .seg button {
    border: 0;
    background: transparent;
    padding: 3px 12px;
    border-radius: 4px;
    color: var(--text2);
    font-size: 12px;
  }
  .seg button.on {
    background: var(--raised);
    color: var(--text);
    box-shadow: 0 0 0 1px var(--stroke2);
  }
  .depth {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
  }
  select {
    height: 28px;
    border-radius: 4px;
    border: 1px solid var(--stroke2);
    background: var(--raised);
    padding: 0 6px;
  }
  .body {
    flex: 1;
    display: grid;
    min-height: 0;
  }
  .banner {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px 6px 14px;
    color: var(--bad);
    background: color-mix(in srgb, var(--bad) 10%, transparent);
    border-bottom: 1px solid var(--stroke);
  }
  .banner span {
    flex: 1;
    min-width: 0;
  }
  .banner.saved {
    color: var(--text2);
    background: var(--accent-soft);
  }
  .left,
  .right {
    display: grid;
    min-height: 0;
    min-width: 0;
  }
  .left {
    grid-template-rows: 40px 1fr;
  }
  .tabwrap {
    container-type: inline-size;
    min-width: 0;
  }
  /* One line always: tighter when the pane is narrow, and it scrolls when even that is too wide. */
  .tabs {
    display: flex;
    height: 100%;
    gap: 4px;
    padding: 0 12px;
    align-items: stretch;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .tabs button {
    position: relative;
    border: 0;
    background: transparent;
    padding: 0 10px;
    color: var(--text2);
    white-space: nowrap;
    flex: none;
  }
  .tabs button:focus-visible {
    outline-offset: -3px;
  }
  .tabs button:hover {
    color: var(--text);
  }
  .tabs button.on {
    color: var(--text);
    font-weight: 600;
  }
  .tabs button.on::after {
    content: '';
    position: absolute;
    left: 10px;
    right: 10px;
    bottom: 0;
    height: 3px;
    border-radius: 2px;
    background: var(--accent);
  }
  @container (max-width: 480px) {
    .tabs {
      gap: 0;
      padding: 0 4px;
    }
    .tabs button {
      padding: 0 7px;
      font-size: 12px;
    }
    .tabs button.on::after {
      left: 7px;
      right: 7px;
    }
  }
  .folders {
    height: 100%;
  }
  .tabbody {
    min-height: 0;
    border-top: 1px solid var(--stroke);
  }
  .splitter {
    cursor: col-resize;
    position: relative;
  }
  .splitter::after {
    content: '';
    position: absolute;
    left: 2px;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--stroke);
  }
  .splitter:focus-visible {
    outline: none;
  }
  .splitter:hover::after,
  .splitter:focus-visible::after {
    background: var(--accent);
    width: 2px;
  }
  .right {
    grid-template-rows: 1fr auto;
    padding: 12px 12px 0 6px;
  }
  .map {
    min-height: 0;
  }
  /* Fixed height: selecting something must never resize (and re-lay out) the map. */
  .inspector {
    container-type: inline-size;
    height: 112px;
    display: grid;
    grid-template-columns: 28px minmax(0, 1fr) auto;
    grid-template-rows: 30px 18px 20px auto;
    align-content: center;
    column-gap: 10px;
    padding: 6px 2px;
    border-top: 1px solid var(--stroke);
    overflow: hidden;
  }
  .ins-ico {
    grid-row: 1 / span 3;
    align-self: start;
    color: var(--text3);
    padding-top: 4px;
  }
  .ins-ico.dir {
    color: #d8b26a;
  }
  .ins-title {
    display: flex;
    gap: 8px;
    align-items: center;
    min-width: 0;
    overflow: hidden;
  }
  .ins-title b {
    font: 600 15px/20px var(--display);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex-shrink: 1;
  }
  .ins-path {
    grid-column: 2 / -1;
    color: var(--text3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 11px;
  }
  .ins-facts {
    grid-column: 2 / -1;
    display: flex;
    gap: 14px;
    font-size: 12px;
    white-space: nowrap;
    overflow: hidden;
  }
  .ins-why {
    grid-column: 2 / -1;
    display: flex;
    align-items: flex-start;
    gap: 6px;
    min-width: 0;
    font-size: 12px;
    line-height: 14px;
    color: var(--text2);
  }
  .ins-why span {
    max-height: 28px;
    overflow: hidden;
  }
  .ins-facts b {
    color: var(--text);
    font-weight: 600;
  }
  .ins-actions {
    display: flex;
    gap: 6px;
  }
  @container (max-width: 680px) {
    .al {
      display: none;
    }
    .ins-actions .btn {
      padding: 0 8px;
    }
  }
  .inspector .hint {
    grid-column: 1 / -1;
    grid-row: 1 / -1;
    align-self: center;
  }
  .hint {
    margin: 0;
    font-size: 12px;
  }
</style>
