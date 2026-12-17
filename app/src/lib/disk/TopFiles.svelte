<script>
  import Icon from '../Icon.svelte';
  import { api, bytes, ago, date, CAT } from '../api.js';
  import { app, toast, toggleStage } from '../state.svelte.js';

  let { focus, version, selected, onselect } = $props();

  let list = $state([]);
  let loading = $state(true);

  $effect(() => {
    const f = focus;
    void version;
    loading = true;
    api.topFiles(f, 300).then(
      (r) => {
        if (f === focus) {
          list = r;
          loading = false;
        }
      },
      () => {
        if (f === focus) {
          list = [];
          loading = false;
        }
      },
    );
  });

  const total = $derived(list.reduce((s, [n]) => s + n.alloc, 0));

  // One tab stop for the list; arrows move the selection, which opens the inspector.
  const rowId = (id) => `tf-row-${id}`;
  const activeId = $derived(list.some(([n]) => n.id === selected) ? rowId(selected) : undefined);
  const stage = (n, folder, quiet, el = null) => {
    const res = toggleStage(n, folder.endsWith('\\') ? folder + n.name : folder + '\\' + n.name, quiet);
    if (el && res === 'covered') el.checked = false;
    return res;
  };
  function stageOver1GB() {
    let added = 0;
    for (const [n, folder] of list) {
      if (n.alloc > 1024 ** 3 && !app.staged[n.id] && stage(n, folder, true) === 'staged') added++;
    }
    toast(added ? `Staged ${added} ${added === 1 ? 'file' : 'files'} over 1 GB.` : 'No unstaged files over 1 GB in this list.');
  }

  function onkey(e) {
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

<div class="top">
  <div class="thead">
    <span></span><span>File</span><span>Folder</span><span class="r">Size on disk</span><span class="r">Modified</span>
  </div>
  <div class="list" role="listbox" aria-label="Largest files" aria-activedescendant={activeId} tabindex="0" onkeydown={onkey}>
    {#if loading && !list.length}
      <p class="muted pad">Finding the largest files…</p>
    {/if}
    {#each list as [n, folder] (n.id)}
      <!-- svelte-ignore a11y_click_events_have_key_events (the list handles keys) -->
      <div id={rowId(n.id)} class="row" class:sel={n.id === selected} role="option" tabindex="-1" aria-selected={n.id === selected} onclick={() => onselect(n.id)}>
        <span class="c"><input type="checkbox" class="chk" tabindex="-1" checked={!!app.staged[n.id]} onclick={(e) => (e.stopPropagation(), stage(n, folder, false, e.currentTarget))} aria-label="Stage {n.name}" /></span>
        <span class="name"><i style="background:{CAT[n.cat]?.color ?? CAT[8].color}"></i><span title={n.name}>{n.name}</span></span>
        <span class="folder muted" title={folder}>{folder}</span>
        <span class="r num">{bytes(n.alloc)}</span>
        <span class="r muted" title={date(n.mtime)}>{ago(n.mtime)}</span>
      </div>
    {/each}
  </div>
  {#if list.length}
    <div class="foot muted">These {list.length} files hold {bytes(total)}. <button class="link" onclick={stageOver1GB}><Icon name="tray" size={13} />Stage every file over 1 GB</button></div>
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
    gap: 12px;
    align-items: center;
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
