<script>
  import { onMount } from 'svelte';
  import Icon from '../Icon.svelte';
  import { api, bytes, ago, date, count, plural, CAT } from '../api.js';
  import { app, toast } from '../state.svelte.js';
  import { stageItem, whyNot, childPath, READ_ONLY } from './actions.js';
  import { isMenuKey, onRowMenu, openAtRow } from './menu.js';

  // With `filter` ({ name, bytes, match(node) }) only the files it matches are listed, picked
  // from the largest files here. That is as many as the backend hands out.
  let { focus, version, selected, filter = null, onselect, onmenu, onback = null } = $props();

  const DEEP = 1000;
  const SHOW = 300;

  let all = $state.raw([]);
  let loading = $state(true);
  const list = $derived(filter ? all.filter(([n]) => filter.match(n)).slice(0, SHOW) : all);
  // Fewer than asked for means every file was looked at.
  const partial = $derived(!!filter && all.length >= DEEP);

  // Opened from a row that is gone now, so the keyboard carries on in the list.
  let listEl;
  onMount(() => {
    if (filter) listEl.focus({ preventScroll: true });
  });

  const deep = $derived(!!filter);
  let seq = 0;
  $effect(() => {
    const f = focus;
    void version;
    const my = ++seq;
    loading = true;
    const done = (r) => {
      if (my !== seq) return;
      all = r;
      loading = false;
    };
    api.topFiles(f, deep ? DEEP : SHOW).then(done, () => done([]));
  });

  const total = $derived(list.reduce((s, [n]) => s + n.alloc, 0));

  // One tab stop for the list; arrows move the selection, which opens the inspector.
  const rowId = (id) => `tf-row-${id}`;
  const activeId = $derived(list.some(([n]) => n.id === selected) ? rowId(selected) : undefined);
  const stage = (n, folder, quiet, el = null) => {
    const res = stageItem(n, childPath(folder, n.name), quiet);
    if (el && res !== 'staged') el.checked = false;
    return res;
  };
  const files = (n) => plural(n, 'file');
  function stageOver1GB() {
    const added = [];
    let kept = 0;
    for (const [n, folder] of list) {
      if (n.alloc <= 1024 ** 3 || app.staged[n.id]) continue;
      if (whyNot(n)) kept++;
      else if (stage(n, folder, true) === 'staged') added.push(n.id);
    }
    const skipped = kept ? ` Left out ${files(kept)} that Windows or your programs need.` : '';
    if (!added.length) return toast(`No more files over 1 GB to stage in this list.${skipped}`);
    const tree = app.treeId;
    const undo = () => {
      // Ids belong to one scan.
      if (app.treeId === tree) for (const id of added) delete app.staged[id];
    };
    toast(`Staged ${files(added.length)} over 1 GB.${skipped}`, 'info', 10000, { label: 'Undo', onclick: undo });
  }

  function menuOnSelected() {
    if (activeId) openAtRow(document.getElementById(activeId), selected, onmenu);
  }

  function onkey(e) {
    if (isMenuKey(e)) return e.preventDefault(), menuOnSelected();
    if (!list.length || e.altKey || e.ctrlKey || e.metaKey) return;
    const i = list.findIndex(([n]) => n.id === selected);
    const go = (j) => onselect(list[Math.max(0, Math.min(list.length - 1, j))][0].id);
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
        go(list.length - 1);
        break;
      case ' ':
      case 'Delete':
        if (i >= 0) stage(list[i][0], list[i][1]);
        break;
      default:
        return;
    }
    e.preventDefault();
  }

  $effect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: 'nearest' });
  });
</script>

<div class="top" class:filtered={!!filter}>
  {#if filter}
    <div class="fhead">
      <button class="btn subtle small" onclick={onback}><Icon name="chevL" size={14} />Types & age</button>
      <b>{filter.name}</b>
    </div>
  {/if}
  <div class="thead">
    <span></span><span>File</span><span>Folder</span><span class="r">Size on disk</span><span class="r">Modified</span>
  </div>
  <div class="list" bind:this={listEl} role="listbox" aria-label={filter ? `Largest files: ${filter.name}` : 'Largest files'} aria-activedescendant={activeId} tabindex="0" onkeydown={onkey} oncontextmenu={(e) => onRowMenu(e, menuOnSelected, onmenu)}>
    {#if loading && !list.length}
      <p class="muted pad">Finding the largest files…</p>
    {:else if !list.length}
      <p class="muted pad">{partial ? `None of the ${count(DEEP)} largest files here match. Open a smaller folder to look deeper.` : 'No files here.'}</p>
    {/if}
    {#each list as [n, folder] (n.id)}
      {@const why = whyNot(n)}
      <!-- svelte-ignore a11y_click_events_have_key_events (the list handles keys) -->
      <div id={rowId(n.id)} data-id={n.id} class="row" class:sel={n.id === selected} role="option" tabindex="-1" aria-selected={n.id === selected} onclick={() => onselect(n.id)}>
        <span class="c" title={why || undefined}><input type="checkbox" class="chk" disabled={!!why} tabindex="-1" checked={!!app.staged[n.id]} onclick={(e) => (e.stopPropagation(), stage(n, folder, false, e.currentTarget))} aria-label="Stage {n.name}" /></span>
        <span class="name"><i style="background:{CAT[n.cat]?.color ?? CAT[8].color}"></i><span title={n.name}>{n.name}</span></span>
        <span class="folder muted" title={folder}>{folder}</span>
        <span class="r num">{bytes(n.alloc)}</span>
        <span class="r muted" title={date(n.mtime)}>{ago(n.mtime)}</span>
      </div>
    {/each}
  </div>
  {#if list.length}
    <div class="foot muted">
      <span>
        {#if filter}{list.length === 1 ? 'This file holds' : `These ${list.length} files hold`} {bytes(total)} of {bytes(filter.bytes)}.{partial && total < filter.bytes ? ` Only the ${count(DEEP)} largest files here were searched.` : ''}{:else}These {list.length} files hold {bytes(total)}.{/if}
      </span>
      <span title={app.summary?.saved ? READ_ONLY : undefined}>
        <button class="link" onclick={stageOver1GB} disabled={!!app.summary?.saved}><Icon name="tray" size={13} />Stage every file over 1 GB</button>
      </span>
    </div>
  {/if}
</div>

<style>
  .top {
    container-type: inline-size;
    display: grid;
    grid-template-rows: 32px 1fr auto;
    height: 100%;
    min-height: 0;
  }
  .top.filtered {
    grid-template-rows: auto 32px 1fr auto;
  }
  .fhead {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 6px 12px 6px 4px;
    border-bottom: 1px solid var(--stroke);
  }
  .fhead b {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .thead,
  .row {
    display: grid;
    grid-template-columns: 28px minmax(140px, 1.2fr) minmax(0, 1fr) 92px 92px;
    gap: 0 10px;
    align-items: center;
    padding-right: 12px;
  }
  .thead {
    font-size: 12px;
    color: var(--text3);
    border-bottom: 1px solid var(--stroke);
  }
  .list {
    overflow: auto;
    padding: 0 4px;
  }
  .row {
    height: 30px;
    border-radius: 4px;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.sel {
    background: var(--sel);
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
  .name i {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    flex: none;
  }
  .name span,
  .folder {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .folder {
    font-size: 12px;
  }
  .r {
    text-align: right;
  }
  @container (max-width: 520px) {
    .thead,
    .row {
      grid-template-columns: 28px minmax(0, 1fr) 80px 88px;
    }
    .folder,
    .thead span:nth-child(3) {
      display: none;
    }
  }
  .pad {
    padding: 16px;
  }
  .foot {
    padding: 10px 12px;
    border-top: 1px solid var(--stroke);
    font-size: 12px;
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: center;
  }
  .link:disabled {
    opacity: 0.45;
    pointer-events: none;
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
