<script module>
  // Explorer unmounts the tabs it isn't showing. A search and its results outlive that.
  const job = $state({
    running: null, // { focus, name, progress } while a search runs
    result: null, // the backend's answer plus { version, minBytes, name }
    error: '',
    note: '', // why earlier results went away
    minBytes: 1024 ** 2,
    cancelling: false,
  });
</script>

<script>
  import { tick } from 'svelte';
  import Responsibility from '../Responsibility.svelte';
  import Icon from '../Icon.svelte';
  import { modal } from '../a11y.js';
  import { api, bytes, count, date, ago, duration, pct, plural, errText } from '../api.js';
  import { app, toast, toggleStage, normPath, refreshTreeAfterDelete } from '../state.svelte.js';
  import { stageItem, whyNot, READ_ONLY } from './actions.js';
  import { isMenuKey, onRowMenu, openAtRow } from './menu.js';

  let { focus, version, selected, onselect, onmenu } = $props();

  const MB = 1024 ** 2;
  const SIZES = [
    [MB, '1 MB'],
    [10 * MB, '10 MB'],
    [100 * MB, '100 MB'],
  ];
  const STALE = 'The scan changed. Find duplicates again.';

  async function start() {
    if (job.running) return;
    const f = focus;
    const v = version;
    const min = job.minBytes;
    job.error = '';
    job.note = '';
    job.result = null;
    job.cancelling = false;
    job.running = { focus: f, name: '', progress: null };
    try {
      const n = await api.node(f).catch(() => null);
      if (job.running) job.running.name = n?.name ?? '';
      const r = await api.dupesFind(f, min, (p) => {
        if (job.running) job.running.progress = p;
      });
      await addKeep(r);
      job.result = { ...r, version: v, minBytes: min, name: n?.name ?? '' };
    } catch (e) {
      const m = errText(e);
      job.error = m === 'Cancelled.' ? '' : m;
    } finally {
      job.running = null;
      job.cancelling = false;
    }
  }

  /** The search doesn't say which copies are protected; their nodes do. */
  async function addKeep(r) {
    const members = allGroups(r).flatMap((g) => g.members);
    const why = new Map();
    for (let i = 0; i < members.length; i += 4000) {
      for (const n of await api.nodes(members.slice(i, i + 4000).map((m) => m.id)).catch(() => [])) why.set(n.id, n.keep);
    }
    for (const m of members) m.keep = why.get(m.id) ?? null;
  }

  async function cancel() {
    job.cancelling = true;
    try {
      await api.dupesCancel();
    } catch (e) {
      job.cancelling = false; // the search is still running; let the user try again
      toast(errText(e), 'bad');
    }
  }

  // Results belong to the tree they were found in. Recycling or cleaning bumps the version too.
  // A merge bumps it as well, but `dropMerged` has already brought the results up to date.
  let merging = false;
  $effect(() => {
    if (job.result && job.result.version !== version) {
      if (merging) {
        job.result.version = version;
        return;
      }
      job.result = null;
      job.note = STALE;
    }
  });

  const prog = $derived(job.running?.progress);
  const frac = $derived(prog ? pct(prog.bytes, prog.bytes_total) : 0);

  // Folder groups first, then file groups, as the page lists them.
  const allGroups = (r) => [...(r.folder_groups ?? []), ...r.groups];

  // What is staged, directly or inside a staged folder.
  const stagedDirs = $derived(
    Object.values(app.staged)
      .filter((s) => s.dir && s.path)
      .map((s) => normPath(s.path) + '\\'),
  );
  // Precompute covered-by-folder status once per stagedDirs/result change (avoids O(M^2 * S)).
  const inDirIds = $derived.by(() => {
    const s = new Set();
    if (!stagedDirs.length || !job.result) return s;
    for (const g of allGroups(job.result)) {
      for (const m of g.members) {
        const p = normPath(m.path);
        if (stagedDirs.some((d) => p.startsWith(d) && normPath(m.path) + '\\' !== d)) s.add(m.id);
      }
    }
    return s;
  });
  const inStagedDir = (m) => inDirIds.has(m.id);
  const covered = (m) => !!app.staged[m.id] || inDirIds.has(m.id);
  // Folders with something staged inside them. They are no longer full copies, so they don't
  // count as the one that stays: staging `A\x` and then the folder B would lose both x's.
  const brokenIds = $derived.by(() => {
    const s = new Set();
    const paths = Object.values(app.staged).filter((x) => x.path).map((x) => normPath(x.path));
    if (!paths.length) return s;
    for (const g of job.result?.folder_groups ?? []) {
      for (const m of g.members) {
        const d = normPath(m.path) + '\\';
        if (paths.some((p) => p.startsWith(d))) s.add(m.id);
      }
    }
    return s;
  });
  const saved = $derived(!!app.summary?.saved);
  const whole = (m) => !covered(m) && !brokenIds.has(m.id);
  const left = (g) => {
    let n = 0;
    for (const m of g.members) if (whole(m)) n++;
    return n;
  };
  // At least one copy of every group stays: the last one not staged can't be.
  const locked = (g, m, free = left(g)) => !covered(m) && free - (whole(m) ? 1 : 0) < 1;
  // A hard link frees nothing, so it adds nothing to the staged total.
  const item = (m) => ({ ...m, alloc: m.linked ? 0 : m.alloc });

  function stage(g, m) {
    if (app.staged[m.id]) return toggleStage(m, m.path);
    if (inStagedDir(m)) return toast('Already included in a staged folder.');
    if (locked(g, m) && !whyNot(m)) return toast('Keep at least one copy. Unstage another copy first.');
    stageItem(item(m), m.path);
  }

  let filterText = $state('');
  let linkGroup = $state(null); // group open in hard-link confirmation dialog
  let linking = $state(false);

  const visibleGroups = $derived.by(() => {
    const groups = job.result?.groups ?? [];
    const q = filterText.trim().toLowerCase();
    if (!q) return groups;
    return groups.filter((g) => g.members.some((m) => (m.path ?? '').toLowerCase().includes(q)));
  });

  /** Stages every copy but the newest, oldest, or shortest path. Copies with other hard-link names are left alone. */
  function keepOne(g, which) {
    const pool = g.members.filter((m) => !inStagedDir(m) && !brokenIds.has(m.id));
    if (!pool.length) return null;
    const keeper = pool.reduce((a, b) => {
      if (which === 'shortest') return b.path.length < a.path.length ? b : a;
      return (which === 'newest' ? b.mtime > a.mtime : b.mtime < a.mtime) ? b : a;
    });
    if (app.staged[keeper.id]) toggleStage(keeper, keeper.path, true);
    let n = 0;
    let b = 0;
    for (const m of g.members) {
      if (m === keeper || m.linked || covered(m)) continue;
      if (stageItem(item(m), m.path, true) === 'staged') {
        n++;
        b += m.alloc;
      }
    }
    return { n, b };
  }

  function keepGroup(g, which) {
    const r = keepOne(g, which);
    if (!r) toast('Every copy is in a staged folder, or has staged items inside it.');
    else if (r.n) toast(`Staged ${plural(r.n, 'copy', 'copies')} · ${bytes(r.b)}`);
    else toast('Nothing more to stage here.');
  }

  function stageAll() {
    let n = 0;
    let b = 0;
    for (const g of visibleGroups) {
      // Respect groups where the user already staged a specific copy.
      if (g.members.some((m) => !!app.staged[m.id])) continue;
      const r = keepOne(g, 'newest');
      if (!r) continue;
      n += r.n;
      b += r.b;
    }
    toast(n ? `Staged ${plural(n, 'extra copy', 'extra copies')} · ${bytes(b)}. The newest copy of each file stays.` : 'Nothing more to stage.', n ? 'good' : 'info');
  }

  // Copies a merge replaces: not ones that are links already, nor ones that are protected.
  const mergeable = (g) => g.members.slice(1).filter((m) => !m.linked && !m.keep);

  /** Bring the results up to date after a merge, so the other groups stay. */
  function dropMerged(g, linkedIds) {
    const r = job.result;
    const done = new Set(linkedIds);
    for (const id of done) delete app.staged[id];
    const before = g.reclaim;
    g.members[0].linked = true;
    for (const m of g.members) if (done.has(m.id)) m.linked = true;
    const left = g.members.filter((m) => !m.linked);
    // Copies that couldn't be linked are still copies.
    g.reclaim = left.reduce((s, m) => s + m.alloc, 0);
    if (!left.length) r.groups = r.groups.filter((x) => x !== g);
    r.reclaim = Math.max(0, r.reclaim - (before - g.reclaim));
  }

  /** Folders that held a merged copy take less space now. */
  async function refreshFolders() {
    const groups = job.result?.folder_groups ?? [];
    if (!groups.length) return;
    const now = new Map((await api.nodes(groups.flatMap((g) => g.members.map((m) => m.id))).catch(() => [])).map((n) => [n.id, n.alloc]));
    for (const g of groups) {
      for (const m of g.members) m.alloc = now.get(m.id) ?? m.alloc;
      const sizes = g.members.map((m) => m.alloc);
      g.reclaim = sizes.reduce((s, x) => s + x, 0) - Math.max(...sizes);
    }
  }

  async function runHardlink() {
    if (!linkGroup || linking) return;
    const group = linkGroup;
    const canon = group.members[0];
    const targets = mergeable(group);
    if (!targets.length) {
      linkGroup = null;
      return;
    }
    linking = true;
    try {
      const rep = await api.dupesHardlink(
        { id: canon.id, path: canon.path },
        targets.map((m) => ({ id: m.id, path: m.path })),
      );
      linkGroup = null;
      if (rep.linked.length) {
        const left = rep.skipped.length ? ` · ${plural(rep.skipped.length, 'copy', 'copies')} left as they were` : '';
        toast(`Hard-linked ${plural(rep.linked.length, 'copy', 'copies')} · freed ${bytes(rep.freed)}${left}`, 'good', left ? 6000 : undefined);
        dropMerged(group, rep.linked.map(([id]) => id));
        merging = true;
        await refreshTreeAfterDelete();
        await tick();
        merging = false;
        await refreshFolders();
      } else {
        const why = rep.skipped[0]?.[1] ?? 'No copies could be hard-linked.';
        toast(why, 'warn', 6000);
      }
    } catch (e) {
      toast(errText(e), 'bad');
    } finally {
      merging = false;
      linking = false;
    }
  }

  const stagedHere = $derived.by(() => {
    if (!job.result) return { n: 0, b: 0 };
    let n = 0;
    let b = 0;
    for (const g of allGroups(job.result)) {
      for (const m of g.members) {
        if (!app.staged[m.id]) continue;
        n++;
        b += m.linked ? 0 : m.alloc;
      }
    }
    return { n, b };
  });

  // One tab stop per group; arrows move the selection, and run on into the next group.
  const rowId = (id) => `dp-row-${id}`;
  const listId = (gi) => `dp-list-${gi}`;
  const activeOf = (g) => (g.members.some((m) => m.id === selected) ? rowId(selected) : undefined);

  // Keyboard order across both kinds of group: folder groups, then the file groups shown.
  const navGroups = $derived([...(job.result?.folder_groups ?? []), ...visibleGroups]);
  const nFolders = $derived(job.result?.folder_groups?.length ?? 0);

  function jump(gi, k) {
    const g = navGroups[gi];
    if (!g) return;
    onselect(g.members.at(k).id);
    document.getElementById(listId(gi))?.focus();
  }

  function menuOnSelected(g) {
    const row = activeOf(g);
    if (row) openAtRow(document.getElementById(row), selected, onmenu);
  }

  function onkey(e, g, gi) {
    if (isMenuKey(e)) return e.preventDefault(), menuOnSelected(g);
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const list = g.members;
    const i = list.findIndex((m) => m.id === selected);
    const go = (j) => {
      if (j >= list.length && gi + 1 < navGroups.length) return jump(gi + 1, 0);
      if (j < 0 && gi > 0) return jump(gi - 1, -1);
      onselect(list[Math.max(0, Math.min(list.length - 1, j))].id);
    };
    switch (e.key) {
      case 'ArrowDown':
        go(i + 1);
        break;
      case 'ArrowUp':
        go(i < 0 ? 0 : i - 1);
        break;
      case 'Home':
        go(0);
        break;
      case 'End':
        go(list.length - 1);
        break;
      case ' ':
      case 'Delete':
        if (i >= 0) stage(g, list[i]);
        break;
      default:
        return;
    }
    e.preventDefault();
  }

  $effect(() => {
    if (selected != null) document.getElementById(rowId(selected))?.scrollIntoView({ block: 'nearest' });
  });
</script>

<div class="dupes">
  {#if job.running}
    <div class="center" aria-live="polite">
      <h3>{job.cancelling ? 'Stopping…' : prog?.phase === 'compare' ? 'Comparing whole files' : 'Checking files of the same size'}</h3>
      <p class="muted small">
        {prog?.phase === 'compare' ? 'Step 2 of 2' : 'Step 1 of 2'}{job.running.name ? ` · in ${job.running.name}` : ''}. Files are only read, never changed.
      </p>
      <div class="bar" class:indet={!frac} role="progressbar" aria-label="Duplicate search progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(frac)}>
        <i style="width:{frac || 30}%"></i>
      </div>
      <p class="muted small num">
        {prog ? `${count(prog.files)} of ${count(prog.files_total)} files · ${bytes(prog.bytes)} of ${bytes(prog.bytes_total)}` : 'Listing files…'}
      </p>
      <button class="btn" onclick={cancel} disabled={job.cancelling}><Icon name="stop" size={14} />Cancel</button>
    </div>
  {:else if job.result}
    {@const r = job.result}
    <div class="head">
      <div class="sum">
        <span class="total num">{bytes(r.reclaim)}</span>
        <span class="muted small">
          can be freed · {plural(r.groups.length + r.more, 'file')} stored more than once{r.name ? ` in ${r.name}` : ''}
        </span>
      </div>
      <span class="spacer"></span>
      {#if r.groups.length}
        <input type="search" class="dp-filter" bind:value={filterText} placeholder="Filter by path or name…" aria-label="Filter duplicate groups" />
        <span title={saved ? READ_ONLY : 'In every group shown, stage each copy but the newest'}>
          <button class="btn small" onclick={stageAll} disabled={saved} aria-label="Stage all extra copies">
            <Icon name="tray" size={14} /><span class="al">Stage all extra copies</span>
          </button>
        </span>
      {/if}
      <button class="btn subtle small" onclick={() => (job.result = null)}>New search</button>
    </div>
    {#if r.focus !== focus}
      <p class="note">
        <Icon name="info" size={14} /><span>These results are for {r.name || 'another folder'}. <button class="link" onclick={start}>Search this folder instead</button></span>
      </p>
    {/if}
    {#if stagedHere.n}
      <p class="note good"><Icon name="tray" size={14} /><span>{plural(stagedHere.n, 'copy', 'copies')} staged · {bytes(stagedHere.b)}. Open the Reclaim tray to move them to the Recycle Bin.</span></p>
    {/if}

    <div class="groups">
      {#if r.folder_groups?.length}
        {#each r.folder_groups as fg, fi (fg.members[0].id)}
          {@const free = left(fg)}
          <section class="group" aria-labelledby="dp-fh-{fi}">
            <div class="ghead">
              <span id="dp-fh-{fi}" class="gt">
                <span class="tag">Identical folder</span>
                <b class="num">{bytes(fg.size)}</b> · {count(fg.files)} files × {fg.members.length} <span class="muted">· frees {bytes(fg.reclaim)}</span>
              </span>
              <span class="spacer"></span>
              {#if !saved}
                <button class="link" onclick={() => keepGroup(fg, 'newest')}>Keep newest</button>
                <button class="link" onclick={() => keepGroup(fg, 'shortest')}>Keep shortest</button>
              {/if}
            </div>
            <div id={listId(fi)} class="list" role="listbox" aria-labelledby="dp-fh-{fi}" aria-activedescendant={activeOf(fg)} tabindex="0" onkeydown={(e) => onkey(e, fg, fi)} oncontextmenu={(e) => onRowMenu(e, () => menuOnSelected(fg), onmenu)}>
              {#each fg.members as m (m.id)}
                {@const inDir = inStagedDir(m)}
                {@const lock = locked(fg, m, free)}
                <!-- svelte-ignore a11y_click_events_have_key_events (the list handles keys) -->
                <div id={rowId(m.id)} data-id={m.id} class="row" class:sel={m.id === selected} role="option" tabindex="-1" aria-selected={m.id === selected} onclick={() => onselect(m.id)}>
                  <span class="c" title={inDir ? 'Inside a staged folder' : whyNot(m) || (lock ? 'The last copy not staged stays' : undefined)}>
                    <input
                      type="checkbox"
                      class="chk"
                      tabindex="-1"
                      checked={covered(m)}
                      disabled={inDir || lock || !!whyNot(m)}
                      onclick={(e) => {
                        e.stopPropagation();
                        stage(fg, m);
                        e.currentTarget.checked = covered(m);
                      }}
                      aria-label="Stage folder {m.rel || m.name}"
                    />
                  </span>
                  <span class="name" title={m.path}>
                    <Icon name="folder" size={14} />
                    <span class="nm">{m.rel || m.name}</span>
                    {#if inDir}<em class="tag">In a staged folder</em>{/if}
                  </span>
                  <span class="r muted num" title={ago(m.mtime)}>{date(m.mtime)}</span>
                </div>
              {/each}
            </div>
          </section>
        {/each}
      {/if}
      {#if !r.groups.length && !r.folder_groups?.length}
        <div class="empty">
          <p><strong>No duplicates of {bytes(r.minBytes)} or more.</strong></p>
          <p class="muted">Every file that size or bigger here is one of a kind. Try a smaller size to look further.</p>
        </div>
      {/if}
      {#each visibleGroups as g, gi (g.members[0].id)}
        {@const free = left(g)}
        <section class="group" aria-labelledby="dp-h-{gi}">
          <div class="ghead">
            <span id="dp-h-{gi}" class="gt">
              <b class="num">{bytes(g.size)}</b> × {g.members.length} <span class="muted">· frees {bytes(g.reclaim)}</span>
            </span>
            <span class="spacer"></span>
            {#if !saved}
              <button class="link" onclick={() => keepGroup(g, 'newest')} title="Stage every copy but the newest">Keep newest</button>
              <button class="link" onclick={() => keepGroup(g, 'oldest')} title="Stage every copy but the oldest">Keep oldest</button>
              <button class="link" onclick={() => keepGroup(g, 'shortest')} title="Stage every copy but the shortest path">Keep shortest</button>
            {/if}
            {#if !saved && mergeable(g).length}
              <button class="link" onclick={() => (linkGroup = g)} title="Replace extra copies with NTFS hard links (keeps both paths, frees space)">Merge (hard link)</button>
            {/if}
          </div>
          {#if free === 0}
            <p class="note bad"><Icon name="warn" size={14} /><span>Every copy is staged. Unstage one to keep the file.</span></p>
          {/if}
          <div id={listId(nFolders + gi)} class="list" role="listbox" aria-labelledby="dp-h-{gi}" aria-activedescendant={activeOf(g)} tabindex="0" onkeydown={(e) => onkey(e, g, nFolders + gi)} oncontextmenu={(e) => onRowMenu(e, () => menuOnSelected(g), onmenu)}>
            {#each g.members as m (m.id)}
              {@const inDir = inStagedDir(m)}
              {@const lock = locked(g, m, free)}
              <!-- svelte-ignore a11y_click_events_have_key_events (the list handles keys) -->
              <div id={rowId(m.id)} data-id={m.id} class="row" class:sel={m.id === selected} role="option" tabindex="-1" aria-selected={m.id === selected} onclick={() => onselect(m.id)}>
                <span class="c" title={inDir ? 'Inside a staged folder' : whyNot(m) || (lock ? 'The last copy not staged stays' : undefined)}>
                  <input
                    type="checkbox"
                    class="chk"
                    tabindex="-1"
                    checked={covered(m)}
                    disabled={inDir || lock || !!whyNot(m)}
                    onclick={(e) => {
                      e.stopPropagation();
                      stage(g, m);
                      e.currentTarget.checked = covered(m);
                    }}
                    aria-label="Stage {m.rel || m.name}"
                  />
                </span>
                <span class="name" title={m.path}>
                  <Icon name="file" size={14} />
                  <span class="nm">{m.rel || m.name}</span>
                  {#if m.linked}<em class="tag" title="This file has other hard-link names. Deleting this one frees nothing.">Hard link</em>{/if}
                  {#if inDir}<em class="tag">In a staged folder</em>{/if}
                </span>
                <span class="r muted num" title={ago(m.mtime)}>{date(m.mtime)}</span>
              </div>
            {/each}
          </div>
        </section>
      {/each}
    </div>
    <div class="foot muted">
      <span>Checked {plural(r.checked, 'file')} in {duration(r.ms)}</span>
      {#if r.more}<span>{plural(r.more, 'smaller group')} not shown ({bytes(r.more_reclaim)})</span>{/if}
      {#if r.cloud}<span>{plural(r.cloud, 'online-only file')} not read</span>{/if}
      {#if r.skipped}<span>{plural(r.skipped, 'file')} couldn't be read or changed since the scan</span>{/if}
    </div>
  {:else}
    <div class="idle">
      <Icon name="layers" size={22} />
      {#if job.note}
        <p class="note plain"><Icon name="info" size={14} /><span>{job.note}</span></p>
      {/if}
      {#if job.error}
        <p class="note plain bad" role="alert"><Icon name="warn" size={14} /><span>{job.error}</span></p>
      {/if}
      <p><strong>Find files stored more than once in this folder.</strong></p>
      <p class="muted">
        Files of the same size are compared, first at both ends and then whole, so most files are never read. Nothing is changed. Online-only OneDrive files are skipped so nothing
        downloads, and two names of one hard-linked file don't count as copies.
      </p>
      <div class="controls">
        <label class="min">
          <span class="muted">Files from</span>
          <select bind:value={job.minBytes}>
            {#each SIZES as [v, label]}<option value={v}>{label}</option>{/each}
          </select>
          <span class="muted">up</span>
        </label>
        <button class="btn primary" onclick={start}><Icon name="search" size={14} />Find duplicates</button>
      </div>
    </div>
  {/if}
</div>

{#if linkGroup}
  {@const canon = linkGroup.members[0]}
  {@const targets = mergeable(linkGroup)}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="hl-title" use:modal={{ onclose: () => (linkGroup = null), canClose: () => !linking }}>
      <h2 id="hl-title">Merge copies with NTFS hard links?</h2>
      <p class="muted">
        Every path stays on disk, sharing one copy of the data (frees about <b class="num">{bytes(linkGroup.reclaim)}</b>).
      </p>
      <p class="warn">
        <b>Warning:</b> editing one linked file edits all linked copies. Best for media, ISOs, and archives — avoid for editable documents.
      </p>
      <div class="hl-list">
        <div class="muted small">The data of this file is kept (every other copy is replaced by a link to it):</div>
        <div class="num small">{canon.path}</div>
        <div class="muted small">Replace with links ({targets.length}):</div>
        {#each targets as t (t.id)}
          <div class="num small">{t.path}</div>
        {/each}
      </div>
      <Responsibility />
      <div class="hl-btns">
        <button class="btn subtle" data-autofocus disabled={linking} onclick={() => (linkGroup = null)}>Cancel</button>
        <button class="btn primary" disabled={linking} onclick={runHardlink}>{linking ? 'Linking…' : 'Merge with hard links'}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .dupes {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .center,
  .idle {
    padding: 24px 20px;
    max-width: 480px;
    display: grid;
    gap: 10px;
    justify-items: start;
  }
  .idle {
    color: var(--text2);
  }
  .idle p {
    margin: 0;
  }
  h3 {
    margin: 0;
    font: 600 16px/22px var(--display);
  }
  .center p {
    margin: 0;
  }
  .small {
    font-size: 12px;
  }
  .controls {
    display: flex;
    flex-wrap: wrap;
    gap: 10px 14px;
    align-items: center;
    margin-top: 6px;
  }
  .min {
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
  .bar {
    width: 100%;
    height: 4px;
    border-radius: 2px;
    background: var(--sel);
    overflow: hidden;
  }
  .bar i {
    display: block;
    height: 100%;
    background: var(--accent);
    border-radius: 2px;
    transition: width 0.2s linear;
  }
  .bar.indet i {
    animation: slide 1.4s ease-in-out infinite;
  }
  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }
  .head {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--stroke);
  }
  .sum {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 10px;
    min-width: 0;
  }
  .total {
    font-size: 18px;
    font-weight: 600;
  }
  .spacer {
    flex: 1;
  }
  .note {
    flex: none;
    display: flex;
    gap: 8px;
    align-items: flex-start;
    margin: 0;
    padding: 8px 12px;
    font-size: 12px;
    color: var(--text2);
    border-bottom: 1px solid var(--stroke);
  }
  .note.plain {
    padding: 0;
    border: 0;
  }
  .note.bad {
    color: var(--bad);
  }
  .note.good {
    color: var(--good);
  }
  .groups {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 4px 4px 8px;
  }
  .empty {
    padding: 20px 16px;
    color: var(--text2);
  }
  .empty p {
    margin: 0 0 6px;
  }
  .group {
    padding: 6px 0 4px;
    border-bottom: 1px solid var(--stroke);
  }
  .group .note {
    border: 0;
    padding: 2px 8px 4px;
  }
  .ghead {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
    padding: 2px 8px 4px;
    font-size: 12px;
  }
  .gt b {
    font-weight: 600;
  }
  .list:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
    border-radius: 4px;
  }
  .row {
    display: grid;
    grid-template-columns: 28px minmax(0, 1fr) 110px;
    gap: 0 10px;
    align-items: center;
    height: 30px;
    padding-right: 8px;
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
    color: var(--text3);
  }
  .nm {
    color: var(--text);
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
  .r {
    text-align: right;
  }
  .num {
    font-variant-numeric: tabular-nums;
  }
  .foot {
    flex: none;
    padding: 10px 12px;
    border-top: 1px solid var(--stroke);
    font-size: 12px;
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
  }
  .link {
    display: inline-flex;
    gap: 6px;
    align-items: center;
    border: 0;
    background: transparent;
    color: var(--accent);
    padding: 0;
    font-size: 12px;
  }
  .link:hover {
    text-decoration: underline;
  }
  .dp-filter {
    height: 28px;
    width: 170px;
    padding: 0 8px;
    border-radius: 4px;
    border: 1px solid var(--stroke2);
    background: var(--raised);
    color: var(--text);
    font-size: 12px;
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
    margin: 0;
    font-size: 16px;
  }
  .dialog p {
    margin: 0;
    font-size: 12px;
  }
  .hl-list {
    display: grid;
    gap: 4px;
    max-height: 180px;
    overflow: auto;
    padding: 8px 10px;
    border-radius: 6px;
    background: var(--card);
    border: 1px solid var(--stroke);
    word-break: break-all;
  }
  .hl-btns {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 10px;
  }
  .warn {
    color: var(--warn);
  }
  @container (max-width: 440px) {
    .row {
      grid-template-columns: 28px minmax(0, 1fr);
    }
    .row > .r {
      display: none;
    }
    .al {
      display: none;
    }
  }
</style>
