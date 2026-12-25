<script>
  import Responsibility from '../lib/Responsibility.svelte';
  import { untrack } from 'svelte';
  import { SvelteSet, SvelteMap } from 'svelte/reactivity';
  import Icon from '../lib/Icon.svelte';
  import { api, bytes, count, ago, plural, errText, nowUnix } from '../lib/api.js';
  import { app, toast, refreshTreeAfterDelete } from '../lib/state.svelte.js';
  import { modal, rowKeys } from '../lib/a11y.js';
  import Planner from '../lib/cleanup/Planner.svelte';
  import { adds } from '../lib/cleanup/plan.js';

  const TIER = {
    rebuildable: { label: 'Rebuilds itself', cls: '', long: 'Tools recreate these on demand. They are deleted for real, not moved to the Recycle Bin.' },
    redownload: { label: 'Download again', cls: 'warn', long: 'These only come back by downloading them again — AI models are often several GB each.' },
    permanent: { label: 'Permanent', cls: 'warn', long: "Removed with Windows' own tools. This can't be undone." },
    setting: { label: 'Windows setting', cls: '', long: 'Turns a Windows feature off or opens the place to shrink it. You can turn it back on later.' },
    guide: { label: 'Steps to follow', cls: '', long: "VibeTree shows the steps. You run them; nothing here runs them for you." },
  };
  const PLAN = 'plan';
  const ART = 'projects';
  const WASTE = 'waste';
  // Packs found from the scan besides build folders: kind → how they're described.
  const SUG = {
    compress: { name: 'Compress old folders', desc: "Folders unchanged for six months that Windows' file compression shrinks, found in your scan", badge: 'Reversible', long: "Files stay where they are and open as before; Windows unpacks them as they're read. Modified files decompress automatically on write." },
    online: { name: 'OneDrive: free up space', desc: 'Files nobody changed in six months that OneDrive also keeps in the cloud', badge: 'Stays in OneDrive', long: "Files stay in OneDrive and download again when you open them. They aren't available offline until then." },
  };
  const isSug = (p) => p in SUG;

  // Lists of things to remove come only from a scan made in this session.
  const scanned = $derived(!!app.summary && !app.summary.saved);

  const noBin = $derived(!!app.summary?.no_bin); // no Recycle Bin on this drive: files go for good

  let data = $state(null);
  let plan = $state(null); // see api.cleanupPlan
  let arts = $state(null);
  let sugg = $state(null); // { compress, online } from the scan
  let waste = $state(null); // { installers, archives } from the scan
  let sysSpace = $state(null); // informational volume gap / system files audit
  let wofBusy = $state(false);
  let wofAsk = $state(null); // { x, algo } waiting for the user to confirm a compression
  let loading = $state(false);
  let error = $state('');
  let pack = $state(PLAN);
  let focused = $state(null); // item id or art:<id>
  const checked = new SvelteSet();
  const checkedArt = new SvelteSet();
  const checkedSug = new SvelteSet(); // `${kind}:${id}`
  const checkedFile = new SvelteSet(); // installers and archives, for the Recycle Bin
  let phase = $state('browse'); // browse | review | running | done
  const results = new SvelteMap();

  // Only the newest build-folder listing may land; an older one belongs to a tree that is gone.
  let artSeq = 0;
  async function loadArts() {
    const my = ++artSeq;
    const [a, sg, wl, ss] = scanned
      ? await Promise.all([
          api.projectArtifacts().catch(() => null),
          api.cleanupSuggestions().catch(() => null),
          api.wasteLenses().catch(() => null),
          api.systemSpaceAudit().catch(() => null),
        ])
      : [null, null, null, null];
    if (my === artSeq) {
      arts = a;
      sugg = sg;
      waste = wl;
      sysSpace = ss;
      await loadPlan(my);
    }
  }
  async function loadPlan(my) {
    let failed = false;
    const p = await api.cleanupPlan().catch(() => ((failed = true), null));
    if (my !== artSeq) return;
    plan = p;
    planFailed = failed;
  }
  let planFailed = $state(false);

  // Windows takes seconds to list drivers, so they join the list when they are ready.
  let driversPending = $state(false);
  let goal = $state(0); // what the planner was asked for
  let measureSeq = 0;
  async function addDrivers(my) {
    driversPending = true;
    const item = await api.cleanupDrivers().catch(() => null);
    if (my !== measureSeq) return; // measured again meanwhile; that run adds its own
    driversPending = false;
    newDrivers = item;
  }
  // An open review must list exactly what it opened with, so the drivers wait until it closes.
  let newDrivers = $state.raw(null);
  $effect(() => {
    const item = newDrivers;
    if (phase !== 'browse' || !item) return;
    untrack(() => {
      newDrivers = null;
      data = { ...data, items: [...data.items.filter((i) => i.id !== item.id), item].sort((a, b) => b.bytes - a.bytes) };
      loadPlan(artSeq);
    });
  });

  async function measure() {
    loading = true;
    error = '';
    const my = ++artSeq;
    const run = ++measureSeq;
    plan = null; // it lists what is being measured again
    newDrivers = null;
    try {
      const [d, a, sg, wl, ss] = await Promise.all([
        api.cleanupScan(),
        scanned ? api.projectArtifacts().catch(() => null) : Promise.resolve(null),
        scanned ? api.cleanupSuggestions().catch(() => null) : Promise.resolve(null),
        scanned ? api.wasteLenses().catch(() => null) : Promise.resolve(null),
        scanned ? api.systemSpaceAudit().catch(() => null) : Promise.resolve(null),
      ]);
      data = d;
      if (my === artSeq) {
        arts = a;
        sugg = sg;
        waste = wl;
        sysSpace = ss;
      }
      clearPicks();
      if (phase === 'review') {
        phase = 'browse';
        toast('The sizes were measured again, so the cleanup was cancelled. Review your selection again.', 'warn');
      }
      await loadPlan(artSeq);
      addDrivers(run);
      if (pack !== PLAN && pack !== ART && pack !== WASTE && !isSug(pack) && !d.items.some((i) => i.pack === pack)) pack = d.items[0]?.pack ?? 'dev';
    } catch (e) {
      error = errText(e);
    } finally {
      loading = false;
    }
  }
  measure();

  function clearPicks() {
    checked.clear();
    checkedArt.clear();
    checkedSug.clear();
    checkedFile.clear();
  }

  // ---------- the planner's keys ----------
  /** The set a planner key is ticked in, and its id there. */
  function slot(key) {
    const m = /^(art|file|compress|online):(\d+)$/.exec(key);
    if (!m) return [checked, key];
    return m[1] === 'art' ? [checkedArt, +m[2]] : m[1] === 'file' ? [checkedFile, +m[2]] : [checkedSug, key];
  }
  const hasKey = (key) => {
    const [set, id] = slot(key);
    return set.has(id);
  };
  function toggleKey(key) {
    const [set, id] = slot(key);
    set.has(id) ? set.delete(id) : set.add(id);
  }
  /** Ticks exactly `keys` among what the planner may pick. Items under "Your call" stay as they are. */
  function chooseKeys(keys) {
    const want = new Set(keys);
    for (const s of plan?.steps ?? []) {
      if (s.level === 'yours') continue;
      const [set, id] = slot(s.key);
      want.has(s.key) ? set.add(id) : set.delete(id);
    }
  }
  const disks = $derived.by(() => {
    const i = data?.items.find((x) => x.id === 'virtual-disks');
    return i && i.bytes > 0 ? { bytes: i.details.reduce((s, d) => s + d.bytes, 0) || i.bytes, n: i.details.length || i.files, reclaimable: i.details.reduce((s, d) => s + (d.reclaimable ?? 0), 0) } : null;
  });

  const wofBlocked = $derived(wofBusy || phase !== 'browse' || !!app.scanning);
  async function runWof(x, algo) {
    if (wofBusy || phase !== 'browse' || app.scanning) return;
    wofAsk = null;
    wofBusy = true;
    try {
      const r = await api.wofCompressFolder({ id: x.id, path: x.path }, algo);
      toast(r.freed ? `Compressed ${count(r.done)} files · saved ${bytes(r.freed)}` : `Compressed ${count(r.done)} files.`, 'good');
      await refreshTreeAfterDelete();
    } catch (e) {
      toast(errText(e), 'bad');
    } finally {
      wofBusy = false;
    }
  }

  // Build-folder ids index the tree that was scanned. When the tree changes (a new scan, a
  // snapshot, a recycle, a cleanup) they may name different folders, so selections by id go.
  let seenVersion = app.version;
  $effect(() => {
    const v = app.version;
    if (v === seenVersion) return;
    seenVersion = v;
    untrack(() => {
      checkedArt.clear();
      checkedSug.clear();
      checkedFile.clear();
      if (/^(art|file|compress|online):/.test(focused ?? '')) focused = null;
      if (phase === 'review') {
        phase = 'browse';
        toast('The scan changed, so the cleanup was cancelled. Review your selection again.', 'warn');
      }
      // During a run the list is left alone; Done reloads everything.
      // The old list names folders of the old scan, so it isn't shown meanwhile.
      if (phase !== 'running') {
        arts = null;
        sugg = null;
        waste = null;
        sysSpace = null;
        plan = null;
        loadArts();
      }
    });
  });

  const packs = $derived.by(() => {
    if (!data) return [];
    const out = data.packs.map((p) => {
      const items = data.items.filter((i) => i.pack === p.id);
      return { ...p, bytes: items.reduce((s, i) => s + i.bytes, 0), n: items.length, sel: items.filter((i) => checked.has(i.id)).length };
    });
    out.push({ id: ART, name: 'Project build folders', desc: 'node_modules, target, .venv, Unity Library and friends, found in your scan', bytes: arts?.reduce((s, a) => s + a.bytes, 0) ?? 0, n: arts?.length ?? 0, sel: checkedArt.size });
    const wasteCount = (waste?.installers?.length ?? 0) + (waste?.archives?.length ?? 0);
    const wasteBytes = (waste?.installers?.reduce((s, x) => s + x.bytes, 0) ?? 0) + (waste?.archives?.reduce((s, x) => s + x.bytes, 0) ?? 0);
    out.push({ id: WASTE, name: 'Old installers & archives', desc: 'Stale Downloads/Desktop installers and likely-extracted archives, from your scan', bytes: wasteBytes, n: wasteCount, sel: checkedFile.size });
    for (const [kind, d] of Object.entries(SUG)) {
      const list = sugg?.[kind] ?? [];
      // OneDrive only shows up when there is a OneDrive with something to offer.
      if (kind === 'online' && !list.length) continue;
      out.push({ id: kind, name: d.name, desc: d.desc, bytes: list.reduce((s, x) => s + x.bytes, 0), n: list.length, sel: list.filter((x) => checkedSug.has(`${kind}:${x.id}`)).length });
    }
    return out;
  });
  const sugList = $derived(isSug(pack) ? (sugg?.[pack] ?? []) : []);
  /** The suggestion a row id like `compress:12` names. */
  function sugOf(rid) {
    const m = /^(compress|online):(\d+)$/.exec(rid ?? '');
    return m ? sugg?.[m[1]]?.find((x) => x.id === +m[2]) : null;
  }

  const items = $derived(data ? data.items.filter((i) => i.pack === pack) : []);
  const cur = $derived(packs.find((p) => p.id === pack));
  // One tab stop in the list (the focused row, else the first); arrow keys move within it.
  const wasteList = $derived([...(waste?.installers ?? []), ...(waste?.archives ?? [])]);
  const rowIds = $derived(pack === WASTE ? wasteList.map((x) => `file:${x.id}`) : pack === ART ? (arts ?? []).map((a) => `art:${a.id}`) : isSug(pack) ? sugList.map((x) => `${pack}:${x.id}`) : items.map((i) => i.id));
  const tabId = $derived(rowIds.includes(focused) ? focused : rowIds[0]);
  const focusFile = $derived(focused?.startsWith?.('file:') ? wasteList.find((x) => `file:${x.id}` === focused) : null);
  const focusItem = $derived(focused?.startsWith?.('art:') || focusFile || sugOf(focused) ? null : data?.items.find((i) => i.id === focused));
  const focusSug = $derived(sugOf(focused));
  const focusArt = $derived(focused?.startsWith?.('art:') ? arts?.find((a) => `art:${a.id}` === focused) : null);

  const selItems = $derived(data ? data.items.filter((i) => checked.has(i.id)) : []);
  const selArts = $derived(arts ? arts.filter((a) => checkedArt.has(a.id)) : []);
  const selSug = $derived(Object.keys(SUG).flatMap((k) => (sugg?.[k] ?? []).filter((x) => checkedSug.has(`${k}:${x.id}`))));
  // A rule's size includes folders a narrower picked rule also empties; count those once.
  const selRuleBytes = $derived(selItems.reduce((s, i) => s + i.bytes - (i.overlaps ?? []).reduce((o, [id, b]) => o + (checked.has(id) ? b : 0), 0), 0));
  const selFiles = $derived(wasteList.filter((x) => checkedFile.has(x.id)));
  const fileBytes = $derived(selFiles.reduce((s, x) => s + x.bytes, 0));
  // Things picked together can sit inside one another; the plan knows how much they share.
  // Files for the Recycle Bin free nothing until it is emptied, so they are counted apart.
  // Two rules that overlap are left to `selRuleBytes`, which knows about the small ones too.
  const isRule = (k) => !k.includes(':');
  const shared = $derived((plan?.steps ?? []).filter((s) => !s.key.startsWith('file:') && s.overlaps.length && hasKey(s.key)).reduce((t, s) => t + s.bytes - adds(s, (k) => !k.startsWith('file:') && !(isRule(k) && isRule(s.key)) && hasKey(k)), 0));
  const selBytes = $derived.by(() => {
    // Previous Windows only opens Disk Cleanup, so it frees nothing here.
    const plain = selItems.reduce((s, i) => s + (i.id === 'windows-old' ? 0 : i.bytes), 0) + selArts.reduce((s, a) => s + a.bytes, 0) + selSug.reduce((s, x) => s + x.bytes, 0);
    const ruleShare = selItems.reduce((s, i) => s + i.bytes, 0) - selRuleBytes;
    return Math.max(0, plain - shared - ruleShare);
  });
  const selCount = $derived(selItems.length + selArts.length + selSug.length + selFiles.length);

  $effect(() => {
    app.cleanupStaged = { count: phase === 'done' ? 0 : selCount, bytes: phase === 'done' ? 0 : selBytes };
  });

  function toggle(id) {
    if (data?.items.find((i) => i.id === id)?.guide) return;
    checked.has(id) ? checked.delete(id) : checked.add(id);
  }
  function toggleSug(rid) {
    checkedSug.has(rid) ? checkedSug.delete(rid) : checkedSug.add(rid);
  }
  function toggleArt(id) {
    checkedArt.has(id) ? checkedArt.delete(id) : checkedArt.add(id);
  }
  function toggleFile(id) {
    checkedFile.has(id) ? checkedFile.delete(id) : checkedFile.add(id);
  }
  function suggested() {
    for (const i of items) if (i.suggested && i.bytes > 0 && !i.guide) checked.add(i.id);
  }
  function staleArts(days) {
    const cut = nowUnix() - days * 86400;
    let added = 0;
    for (const a of arts ?? []) {
      if (a.auto_stale !== false && a.touched && a.touched < cut && !checkedArt.has(a.id)) {
        checkedArt.add(a.id);
        added++;
      }
    }
    toast(added ? `Selected ${added} untouched build ${added === 1 ? 'folder' : 'folders'}.` : 'No untouched build folders matched.');
  }
  const runnable = $derived(items.filter((i) => !i.guide));
  const allInPack = $derived(
    pack === WASTE ? wasteList.length > 0 && checkedFile.size === wasteList.length : pack === ART ? (arts?.length ?? 0) > 0 && checkedArt.size === arts.length : isSug(pack) ? sugList.length > 0 && sugList.every((x) => checkedSug.has(`${pack}:${x.id}`)) : runnable.length > 0 && runnable.every((i) => checked.has(i.id)),
  );
  function toggleAll() {
    if (isSug(pack)) {
      if (!sugList.length) return;
      for (const x of sugList) allInPack ? checkedSug.delete(`${pack}:${x.id}`) : checkedSug.add(`${pack}:${x.id}`);
    } else if (pack === WASTE) {
      const all = allInPack;
      for (const x of wasteList) all ? checkedFile.delete(x.id) : checkedFile.add(x.id);
    } else if (pack === ART) {
      if (!arts?.length) return;
      if (allInPack) checkedArt.clear();
      else arts.forEach((a) => checkedArt.add(a.id));
    } else if (allInPack) runnable.forEach((i) => checked.delete(i.id));
    else runnable.forEach((i) => checked.add(i.id));
  }

  // ---------- review & run ----------
  const groups = $derived.by(() => {
    const g = { rebuildable: [], redownload: [], permanent: [], setting: [] };
    for (const i of selItems) g[i.tier].push(i);
    return g;
  });
  const adminCount = $derived(selItems.filter((i) => i.admin && i.id !== 'windows-old').length);

  let freed = $state(0);
  let runError = $state('');
  // Names and expected sizes captured when the run starts; the lists behind them reload under us.
  const runInfo = new Map();
  const UNKNOWN = 'Unknown — check Disk';

  async function run() {
    if (phase !== 'review') return; // a second click must not send a second run
    const ids = selItems.map((i) => i.id);
    const artifacts = selArts.map((a) => ({ id: a.id, path: a.path }));
    const extras = selSug.map((x) => ({ kind: x.kind, id: x.id, path: x.path }));
    const files = selFiles.map((x) => ({ id: x.id, path: x.path }));
    phase = 'running';
    results.clear();
    runInfo.clear();
    freed = 0;
    runError = '';
    for (const i of selItems) {
      runInfo.set(i.id, { label: i.name, expected: i.bytes });
      results.set(i.id, { state: 'queued' });
    }
    for (const a of selArts) {
      runInfo.set(`art:${a.id}`, { label: `${a.project} · ${a.kind}`, expected: a.bytes });
      results.set(`art:${a.id}`, { state: 'queued' });
    }
    for (const x of selSug) {
      // Neither frees a known amount: compression is measured after, OneDrive frees it later.
      runInfo.set(`${x.kind}:${x.id}`, { label: `${x.kind === 'compress' ? 'Compress' : 'Online only'} · ${x.name}`, expected: x.kind === 'compress' ? x.bytes : 0 });
      results.set(`${x.kind}:${x.id}`, { state: 'queued' });
    }
    for (const x of selFiles) {
      runInfo.set(`file:${x.id}`, { label: noBin ? x.name : `Recycle Bin · ${x.name}`, expected: 0 });
      results.set(`file:${x.id}`, { state: 'queued' });
    }
    try {
      if (ids.length || artifacts.length || extras.length) {
        const out = await api.cleanupRun(ids, artifacts, extras, (r) => results.set(r.id, r));
        for (const r of out) results.set(r.id, r);
      }
      // After the rules, so emptying the Recycle Bin doesn't take these with it.
      if (files.length) {
        for (const x of files) results.set(`file:${x.id}`, { state: 'running' });
        const r = await api.recycle(files, noBin);
        const why = new Map(r.refused ?? []);
        const moved = new Set(r.removed ?? []);
        for (const x of files) {
          results.set(`file:${x.id}`, moved.has(x.id) ? { state: 'done', freed: noBin ? x.bytes : 0, detail: noBin ? 'Deleted for good.' : 'In the Recycle Bin. Empty it to get the space back.' } : { state: 'failed', detail: why.get(x.path) ?? r.error ?? "Windows couldn't move it." });
          if (moved.has(x.id)) delete app.staged[x.id];
        }
      }
    } catch (e) {
      runError = errText(e);
      toast(runError, 'bad');
    } finally {
      // Whatever never reported back may or may not have happened. Say so, and never show
      // the expected size as if it had been freed.
      for (const [id, r] of [...results]) if (r.state === 'queued' || r.state === 'running') results.set(id, { ...r, state: 'unknown', detail: UNKNOWN });
      freed = [...results.values()].reduce((s, r) => s + (r.freed || 0), 0);
      await refreshTreeAfterDelete(); // folders may be gone even when the run failed, so the Disk tree refreshes
      phase = 'done';
    }
  }

  const binned = $derived(noBin ? 0 : [...results].filter(([id, r]) => id.startsWith('file:') && r.state === 'done').length);
  const doneTitle = $derived(!freed && binned ? `Moved ${plural(binned, 'file')} to the Recycle Bin` : `Freed ${bytes(freed)}`);
  const unknownCount = $derived([...results.values()].filter((r) => r.state === 'unknown').length);

  function finish() {
    phase = 'browse';
    results.clear();
    runInfo.clear();
    measure();
  }

  function closeDialog() {
    if (phase === 'review') phase = 'browse';
    else if (phase === 'done') finish();
  }
</script>

<div class="cleanup">
  <aside class="packs">
    <div class="ph">
      <h2>Cleanup</h2>
      <button class="btn subtle icon" onclick={measure} disabled={loading || phase === 'running'} aria-label="Measure again" title="Measure again"><Icon name="refresh" size={15} /></button>
    </div>
    <button class="pack plan" class:on={pack === PLAN} onclick={() => ((pack = PLAN), (focused = null))}>
      <span class="pn">Free up space</span>
      <span class="pd muted">Say how much, see what could go</span>
    </button>
    {#each packs as p (p.id)}
      <button class="pack" class:on={pack === p.id} onclick={() => ((pack = p.id), (focused = null))}>
        <span class="pn">{p.name}</span>
        <span class="num pb">{(p.id === ART || p.id === WASTE || isSug(p.id)) && !scanned ? '' : `${p.id === 'compress' && p.bytes ? '~' : ''}${bytes(p.bytes)}`}</span>
        <span class="pd muted">{(p.id === ART || p.id === WASTE || isSug(p.id)) && !scanned ? 'Scan a drive to find these' : p.sel ? `${p.sel} of ${plural(p.n, 'item')} selected` : plural(p.n, 'item')}</span>
      </button>
    {/each}
    {#if sysSpace && sysSpace.volume_total > 0}
      <div class="sys-card">
        <div class="sc-title">Where did the rest go?</div>
        <div class="sc-row"><span class="muted">Volume used</span><span class="num">{bytes(sysSpace.volume_used)}</span></div>
        <div class="sc-row"><span class="muted">In this scan</span><span class="num">{bytes(sysSpace.scanned)}</span></div>
        {#if sysSpace.unaccounted > 0}
          <div class="sc-row"><span class="muted">Unaccounted</span><span class="num">{bytes(sysSpace.unaccounted)}</span></div>
        {/if}
        {#if sysSpace.hiberfil > 0}<div class="sc-row"><span class="muted">Hibernation{sysSpace.system_files_in_scan ? ' (in scan)' : ''}</span><span class="num">{bytes(sysSpace.hiberfil)}</span></div>{/if}
        {#if sysSpace.pagefile > 0}<div class="sc-row"><span class="muted">Pagefile{sysSpace.system_files_in_scan ? ' (in scan)' : ''}</span><span class="num">{bytes(sysSpace.pagefile)}</span></div>{/if}
        {#if sysSpace.svi > 0}<div class="sc-row"><span class="muted">Restore points (in scan)</span><span class="num">{bytes(sysSpace.svi)}</span></div>{/if}
        {#if !sysSpace.system_files_in_scan && sysSpace.unaccounted > 1024 ** 3}
          <p class="sc-note muted">Unaccounted space is usually System Restore points (VSS), NTFS metadata, or other users' Recycle Bins. Run a Fast Scan to see protected folders.</p>
        {/if}
      </div>
    {/if}
    {#if loading && !data}
      <p class="muted measuring">Measuring caches in about 40 places…</p>
    {/if}
  </aside>

  <section class="main">
    {#if error}
      <div class="error"><Icon name="warn" size={16} />{error}</div>
    {:else if pack === PLAN}
      <Planner bind:goal {plan} loading={loading || (!plan && !!data && !planFailed)} has={hasKey} toggle={toggleKey} choose={chooseKeys} {focused} onfocus={(k) => (focused = k)} {disks} ondisks={() => ((pack = 'windows'), (focused = 'virtual-disks'))} />
    {:else if !data}
      <div class="skeleton">
        {#each Array(7) as _}<div class="sk"></div>{/each}
      </div>
    {:else}
      <header class="mh">
        <div>
          <h3>{cur?.name}</h3>
          <p class="muted">{cur?.desc}</p>
        </div>
        <div class="mh-actions">
          {#if pack === ART}
            <button class="btn small" onclick={() => staleArts(90)} disabled={!arts?.length}>Select untouched 3+ months</button>
          {:else if isSug(pack) || pack === WASTE}
            <span></span>
          {:else if items.some((i) => i.suggested && i.bytes > 0 && !i.guide)}
            <button class="btn small" onclick={suggested}>Select suggested</button>
          {/if}
        </div>
      </header>

      <div class="thead" class:art={pack === ART || pack === WASTE || isSug(pack)}>
        <span><input type="checkbox" class="chk" checked={allInPack} disabled={(pack === WASTE ? !wasteList.length : pack === ART ? !arts?.length : isSug(pack) ? !sugList.length : !runnable.length)} onchange={toggleAll} aria-label="Select all in {cur?.name}" /></span>
        {#if pack === ART}
          <span>Project</span><span class="c-opt">Last change</span><span class="r">Size</span>
        {:else if pack === WASTE}
          <span>File</span><span class="c-opt">Modified</span><span class="r">Size</span>
        {:else if isSug(pack)}
          <span>Folder</span><span class="c-opt">Last change</span><span class="r">{pack === 'compress' ? 'Could save' : 'On this disk'}</span>
        {:else}
          <span>What</span><span class="r c-opt">Files</span><span class="r">Size</span>
        {/if}
      </div>

      <div class="rows" role="grid" aria-label={cur?.name}>
        {#if pack === WASTE}
          {#if !scanned}
            <p class="empty muted">Old installers and extracted archives are found from a scan. Scan a drive in Disk first.</p>
          {:else if !(waste?.installers?.length || waste?.archives?.length)}
            <p class="empty muted">No stale installers or likely-extracted archives found in this scan.</p>
          {:else}
            {#each wasteList as x (x.id)}
              {@const rid = `file:${x.id}`}
              <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
              <div class="row art" class:on={focused === rid} data-row={rid} role="row" aria-selected={checkedFile.has(x.id)} tabindex={tabId === rid ? 0 : -1} onclick={() => (focused = rid)} onfocus={() => (focused = rid)} onkeydown={(e) => rowKeys(e, { toggle: () => toggleFile(x.id), open: () => (focused = rid), move: (id) => (focused = id) })}>
                <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checkedFile.has(x.id)} onclick={(e) => (e.stopPropagation(), toggleFile(x.id))} aria-label="Select {x.name}" /></span>
                <span class="nm" role="gridcell">
                  <b>{x.name}</b>
                  <span class="badge">{x.folder_name ? `Looks unpacked in ${x.folder_name}` : x.kind === 'installer' ? 'Installer' : 'Archive'}</span>
                  {#if x.installed_app}<span class="badge">Installed: {x.installed_app}</span>{/if}
                  <span class="sub muted num">{x.path}</span>
                </span>
                <span role="gridcell" class="muted c-opt">{ago(x.mtime)}</span>
                <span role="gridcell" class="num r">{bytes(x.bytes)}</span>
              </div>
            {/each}
          {/if}
        {:else if pack === ART}
          {#if !scanned}
            <p class="empty muted">Build folders are found from a scan. Scan a drive in Disk first.</p>
          {:else if !arts?.length}
            <p class="empty muted">No build folders in this scan.</p>
          {:else}
            {#each arts as a (a.id)}
              {@const rid = `art:${a.id}`}
              <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
              <div class="row art" class:on={focused === rid} data-row={rid} role="row" aria-selected={checkedArt.has(a.id)} tabindex={tabId === rid ? 0 : -1} onclick={() => (focused = rid)} onfocus={() => (focused = rid)} onkeydown={(e) => rowKeys(e, { toggle: () => toggleArt(a.id), open: () => (focused = rid), move: (id) => (focused = id) })}>
                <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checkedArt.has(a.id)} onclick={(e) => (e.stopPropagation(), toggleArt(a.id))} aria-label="Select {a.project} {a.kind}" /></span>
                <span class="nm" role="gridcell">
                  <b>{a.project}</b><span class="badge">{a.kind}</span>{#if a.git}<span class="badge">git</span>{/if}
                  <span class="sub muted num">{a.project_path}</span>
                </span>
                <span role="gridcell" class:stale={a.touched && a.touched < nowUnix() - 90 * 86400} class="muted c-opt">{ago(a.touched)}</span>
                <span role="gridcell" class="num r">{bytes(a.bytes)}</span>
              </div>
            {/each}
          {/if}
        {:else if isSug(pack)}
          {#if !scanned}
            <p class="empty muted">These are found from a scan. Scan a drive in Disk first.</p>
          {:else if !sugList.length}
            <p class="empty muted">{pack === 'compress' ? 'No folder in this scan is old and big enough to be worth compressing.' : 'No OneDrive folder in this scan keeps old files on this disk.'}</p>
          {:else}
            {#each sugList as x (x.id)}
              {@const rid = `${pack}:${x.id}`}
              <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
              <div class="row art" class:on={focused === rid} data-row={rid} role="row" aria-selected={checkedSug.has(rid)} tabindex={tabId === rid ? 0 : -1} onclick={() => (focused = rid)} onfocus={() => (focused = rid)} onkeydown={(e) => rowKeys(e, { toggle: () => toggleSug(rid), open: () => (focused = rid), move: (id) => (focused = id) })}>
                <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checkedSug.has(rid)} onclick={(e) => (e.stopPropagation(), toggleSug(rid))} aria-label="Select {x.name}" /></span>
                <span class="nm" role="gridcell">
                  <b>{x.name}</b><span class="badge">{SUG[pack].badge}</span>
                  <span class="sub muted num">{x.path}</span>
                </span>
                <span role="gridcell" class="muted c-opt">{ago(x.touched)}</span>
                <span role="gridcell" class="num r">{pack === 'compress' ? '~' : ''}{bytes(x.bytes)}</span>
              </div>
            {/each}
          {/if}
        {:else}
          {#each items as i (i.id)}
            <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
            <div class="row" class:on={focused === i.id} data-row={i.id} role="row" aria-selected={checked.has(i.id)} tabindex={tabId === i.id ? 0 : -1} onclick={() => (focused = i.id)} onfocus={() => (focused = i.id)} onkeydown={(e) => rowKeys(e, { toggle: () => toggle(i.id), open: () => (focused = i.id), move: (id) => (focused = id) })}>
              <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={checked.has(i.id)} disabled={i.guide} title={i.guide ? 'Steps to follow yourself; nothing to run' : undefined} onclick={(e) => (e.stopPropagation(), toggle(i.id))} aria-label="Select {i.name}" /></span>
              <span class="nm" role="gridcell">
                <b>{i.name}</b>
                <span class="badge {TIER[i.tier].cls}">{TIER[i.tier].label}</span>
                {#if i.admin}<span class="shield" title="Needs administrator rights"><Icon name="shield" size={13} /></span>{/if}
                <span class="sub muted">{i.what}</span>
              </span>
              <span role="gridcell" class="num r muted c-opt">{i.files ? count(i.files) : ''}</span>
              <span role="gridcell" class="num r" title={i.estimate ? 'An estimate, not a measurement' : undefined}>{i.bytes ? `${i.estimate ? '~' : ''}${bytes(i.bytes)}` : '—'}</span>
            </div>
          {:else}
            {#if !(pack === 'system' && driversPending)}<p class="empty muted">Nothing to clean here.</p>{/if}
          {/each}
          {#if pack === 'system' && driversPending}<p class="empty muted small" role="status">Asking Windows about old driver versions…</p>{/if}
        {/if}
      </div>
    {/if}

    <footer class="bar" class:show={selCount > 0} inert={!(selCount > 0)}>
      <span>
        {#if selCount > selFiles.length}<b class="num">{bytes(selBytes)}</b> <span class="muted">from {plural(selCount - selFiles.length, 'item')}</span>{/if}
        {#if selFiles.length}<span class="muted">{selCount > selFiles.length ? ' + ' : ''}{bytes(fileBytes)} {noBin ? 'of files, deleted for good' : 'to the Recycle Bin'}</span>{/if}
      </span>
      <span class="spacer"></span>
      <button class="btn subtle" onclick={clearPicks}>Clear</button>
      <button class="btn primary" onclick={() => (phase = 'review')}>Review and clean</button>
    </footer>
  </section>

  <aside class="inspect">
    {#if focusItem}
      <h4>{focusItem.name}</h4>
      <span class="badge {TIER[focusItem.tier].cls}">{TIER[focusItem.tier].label}</span>
      <dl>
        <dt>What it is</dt>
        <dd>{focusItem.what}</dd>
        <dt>What you give up</dt>
        <dd>{focusItem.cost}</dd>
        <dt>{focusItem.tier === 'guide' ? 'What to do' : focusItem.tier === 'setting' ? 'What VibeTree does' : 'How VibeTree removes it'}</dt>
        <dd>{focusItem.how}</dd>
      </dl>
      {#if focusItem.paths.length}
        <div class="paths">
          {#each focusItem.paths as p}
            <button class="path num" onclick={() => api.revealPath(p).catch((e) => toast(errText(e), 'bad'))} title="Show in Explorer"><Icon name="open" size={12} />{p}</button>
          {/each}
        </div>
      {/if}
      {#if focusItem.details.length}
        <div class="details">
          {#each focusItem.details as d}
            <div class="det"><span>{d.label}</span><span class="num muted">{bytes(d.bytes)}</span><span class="num muted note">{d.note}</span>{#if d.reclaimable != null}<span class="note come">{d.reclaimable >= 100e6 ? `About ${bytes(d.reclaimable)} can come back` : 'Nothing worth shrinking'}</span>{/if}</div>
          {/each}
        </div>
      {/if}
      {#if focusItem.steps?.length}
        <div class="steps">
          <span class="muted small">Run in a terminal, one at a time:</span>
          {#each focusItem.steps as st}
            {@const cmd = st.split('   (')[0]}
            <div class="step">
              <code>{cmd}</code>
              <button class="btn subtle icon" title="Copy" aria-label="Copy {cmd}" onclick={() => navigator.clipboard?.writeText(cmd).then(() => toast('Copied.'), () => toast("Couldn't copy.", 'warn'))}><Icon name="copy" size={13} /></button>
              {#if st.includes('   (')}<span class="muted small">{st.slice(st.indexOf('   (') + 4, -1)}</span>{/if}
            </div>
          {/each}
        </div>
      {/if}
    {:else if focusSug}
      <h4>{focusSug.name}</h4>
      <span class="badge">{SUG[focusSug.kind].badge}</span>
      <dl>
        <dt>Folder</dt>
        <dd class="num">{focusSug.path}</dd>
        <dt>Last change inside</dt>
        <dd>{ago(focusSug.touched)}</dd>
        <dt>{focusSug.kind === 'compress' ? 'Why it is listed' : 'What changes'}</dt>
        <dd>{focusSug.note}</dd>
        <dt>{focusSug.kind === 'compress' ? 'Could save' : 'Frees'}</dt>
        <dd>{focusSug.kind === 'compress' ? `About ${bytes(focusSug.bytes)} of ${bytes(focusSug.size)}, an estimate${focusSug.compress_files ? `, from ${count(focusSug.compress_files)} files` : ''}` : `${bytes(focusSug.bytes)} in ${count(focusSug.files)} files`}</dd>
        <dt>What you give up</dt>
        <dd>{SUG[focusSug.kind].long}</dd>
      </dl>
      <button class="btn small" onclick={() => api.revealPath(focusSug.path).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={14} />Show in Explorer</button>
      {#if focusSug.kind === 'compress'}
        <div class="wof-acts">
          <button class="btn small primary" disabled={wofBlocked} onclick={() => (wofAsk = { x: focusSug, algo: 'xpress8k' })}>{wofBusy ? 'Compressing…' : 'Compress (balanced)'}</button>
          <button class="btn small" disabled={wofBlocked} onclick={() => (wofAsk = { x: focusSug, algo: 'lzx' })} title="Higher ratio, slower. Best for cold folders and older games.">Compress (maximum)</button>
        </div>
      {/if}
    {:else if focusFile}
      <h4>{focusFile.name}</h4>
      <dl>
        <dt>File</dt>
        <dd class="num">{focusFile.path}</dd>
        <dt>Why it is listed</dt>
        <dd>{focusFile.folder_name ? `A folder named ${focusFile.folder_name} (${bytes(focusFile.folder_bytes)}) sits beside it, so it looks unpacked already. Check that it is before removing the archive.` : focusFile.installed_app ? `${focusFile.installed_app} is installed, so its installer has done its job.` : 'An installer or disk image that has not changed in a month.'}</dd>
        <dt>How VibeTree removes it</dt>
        <dd>{noBin ? 'Deletes it for good: this drive has no Recycle Bin.' : 'Moves it to the Recycle Bin. The space comes back when you empty the bin.'}</dd>
        <dt>Last change</dt>
        <dd>{ago(focusFile.mtime)}</dd>
      </dl>
      <button class="btn small" onclick={() => api.revealPath(focusFile.path).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={14} />Show in Explorer</button>
    {:else if focusArt}
      <h4>{focusArt.project} · {focusArt.kind}</h4>
      <dl>
        <dt>Folder</dt>
        <dd class="num">{focusArt.path}</dd>
        <dt>Project last changed</dt>
        <dd>{ago(focusArt.touched)} (not counting {focusArt.kind})</dd>
        <dt>To get it back</dt>
        <dd>{#if /^[A-Z]/.test(focusArt.rebuild)}{focusArt.rebuild}.{:else if focusArt.rebuild}Run <code>{focusArt.rebuild}</code> in the project folder.{:else}By hand.{/if}</dd>
        {#if focusArt.caution}
          <dt>Note</dt>
          <dd class="warn">{focusArt.caution}</dd>
        {/if}
        <dt>Size</dt>
        <dd>{bytes(focusArt.bytes)} · {count(focusArt.files)} files</dd>
      </dl>
      <button class="btn small" onclick={() => api.revealPath(focusArt.path).catch((e) => toast(errText(e), 'bad'))}><Icon name="open" size={14} />Show in Explorer</button>
    {:else}
      <p class="muted">Select a row to see what it is, what removing it costs, and exactly what VibeTree will do.</p>
      <p class="muted small">Every rule points at a fixed location. Folders are emptied, never followed through links, and files that are in use are left alone.</p>
    {/if}
  </aside>
</div>

{#if wofAsk}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="wof-title" use:modal={{ onclose: () => (wofAsk = null) }}>
      <h2 id="wof-title">Compress this folder?</h2>
      <p class="num">{wofAsk.x.path}</p>
      <p>
        About {bytes(wofAsk.x.bytes)} could be saved, an estimate{wofAsk.x.compress_files ? `, across ${plural(wofAsk.x.compress_files, 'file')}` : ''}.
        {wofAsk.algo === 'lzx' ? 'Maximum compression saves the most but is the slowest.' : ''}
        This can take a long time when there are many files. Files stay where they are and open as before, and you can uncompress the folder later.
      </p>
      <Responsibility />
      <div class="dlg-actions">
        <button class="btn" data-autofocus onclick={() => (wofAsk = null)}>Cancel</button>
        <button class="btn primary" onclick={() => runWof(wofAsk.x, wofAsk.algo)}>Compress</button>
      </div>
    </div>
  </div>
{/if}

{#if phase !== 'browse'}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="clean-title" use:modal={{ onclose: closeDialog, canClose: () => phase !== 'running' }}>
      {#if phase === 'review'}
        <h2 id="clean-title">{selBytes ? `Clean ${bytes(selBytes)}?` : selFiles.length < selCount ? `Clean ${plural(selCount, 'item')}?` : noBin ? `Delete ${plural(selFiles.length, 'file')} for good?` : `Move ${plural(selFiles.length, 'file')} to the Recycle Bin?`}</h2>
        <div class="groups">
          {#each Object.entries(groups) as [tier, list]}
            {#if list.length}
              <div class="grp">
                <div class="gh"><span class="badge {TIER[tier].cls}">{TIER[tier].label}</span><span class="num">{bytes(list.reduce((s, i) => s + i.bytes, 0))}</span></div>
                <p class="muted">{TIER[tier].long}</p>
                <div class="gl">{list.map((i) => i.name).join(' · ')}</div>
              </div>
            {/if}
          {/each}
          {#each Object.keys(SUG) as kind}
            {@const list = selSug.filter((x) => x.kind === kind)}
            {#if list.length}
              <div class="grp">
                <div class="gh"><span class="badge">{SUG[kind].badge}</span><span class="num">{kind === 'compress' ? '~' : ''}{bytes(list.reduce((s, x) => s + x.bytes, 0))}</span></div>
                <p class="muted">{SUG[kind].long}</p>
                <div class="gl">{list.map((x) => x.name).join(' · ')}</div>
              </div>
            {/if}
          {/each}
          {#if selArts.length}
            <div class="grp">
              <div class="gh"><span class="badge">Build folders</span><span class="num">{bytes(selArts.reduce((s, a) => s + a.bytes, 0))}</span></div>
              <p class="muted">Deleted for real. Each project rebuilds its folder with its own command (npm install, cargo build…).</p>
              <div class="gl">{selArts.map((a) => `${a.project}/${a.kind}`).join(' · ')}</div>
              {#if selArts.some((a) => !a.rebuild)}
                <p class="note warn"><Icon name="warn" size={14} /><span>No command brings these back, because nothing lists the packages in them: {selArts.filter((a) => !a.rebuild).map((a) => `${a.project}/${a.kind}`).join(' · ')}</span></p>
              {/if}
            </div>
          {/if}
          {#if selFiles.length}
            <div class="grp">
              <div class="gh"><span class="badge">{noBin ? 'Permanent' : 'Recycle Bin'}</span><span class="num">{bytes(fileBytes)}</span></div>
              <p class="muted">{noBin ? "This drive has no Recycle Bin, so these files are deleted for good. You can't get them back." : 'Moved to the Recycle Bin, so you can still get them back. The space returns when you empty it.'}</p>
              <div class="gl">{selFiles.map((x) => x.name).join(' · ')}</div>
            </div>
          {/if}
        </div>
        {#if adminCount}
          <p class="note"><Icon name="shield" size={14} />{plural(adminCount, 'item')} need administrator rights.{app.env?.elevated ? '' : ' Windows asks once for all of them.'}</p>
        {/if}
        <Responsibility />
        <div class="dlg-actions">
          <button class="btn" onclick={() => (phase = 'browse')}>Cancel</button>
          <button class="btn primary" onclick={run}>Clean {plural(selCount, 'item')}</button>
        </div>
      {:else}
        <h2 id="clean-title">{phase === 'running' ? 'Cleaning…' : doneTitle}</h2>
        {#if phase === 'done' && (runError || unknownCount)}
          <p class="note warn" role="alert">
            <Icon name="warn" size={14} />
            <span>{runError ? `The cleanup stopped early: ${runError.replace(/[.]$/, '')}. ` : ''}{unknownCount ? `${plural(unknownCount, 'item')} may or may not have been cleaned. The Disk view has refreshed; check there.` : ''}</span>
          </p>
        {/if}
        <div class="results" role="list">
          {#each [...results] as [id, r] (id)}
            <div class="res" role="listitem">
              <span class="st {r.state}">
                {#if r.state === 'done'}<Icon name="check" size={14} />{:else if r.state === 'failed' || r.state === 'unknown'}<Icon name="warn" size={14} />{:else if r.state === 'skipped'}<Icon name="close" size={12} />{:else if r.state === 'opened'}<Icon name="open" size={14} />{:else if r.state === 'running'}<span class="spin"></span>{:else}<span class="dot"></span>{/if}
              </span>
              <span class="rn">
                {runInfo.get(id)?.label ?? id}
                {#if r.detail}<span class="muted rd">{r.detail}</span>{/if}
              </span>
              <span class="num r" class:muted={r.state === 'queued' || r.state === 'running'}>{r.state === 'done' && id.startsWith('file:') ? (noBin ? 'Deleted' : 'Moved') : r.state === 'done' && id.startsWith('online:') ? 'Frees later' : r.state === 'done' ? bytes(r.freed ?? 0) : r.state === 'queued' || r.state === 'running' ? bytes(runInfo.get(id)?.expected) : r.freed > 0 ? bytes(r.freed) : ''}</span>
            </div>
          {/each}
        </div>
        <div class="dlg-actions">
          <button class="btn primary" data-autofocus disabled={phase === 'running'} onclick={finish}>Done</button>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .cleanup {
    display: grid;
    grid-template-columns: 250px minmax(0, 1fr) 300px;
    height: 100%;
  }
  @media (max-width: 1240px) {
    .cleanup {
      grid-template-columns: 214px minmax(0, 1fr) 256px;
    }
  }
  .packs {
    border-right: 1px solid var(--stroke);
    padding: 14px 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow: auto;
  }
  .ph {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 0 8px 10px;
  }
  h2 {
    margin: 0;
    font: 600 20px/28px var(--display);
  }
  .icon {
    width: 30px;
    padding: 0;
    justify-content: center;
  }
  .pack {
    position: relative;
    display: grid;
    grid-template-columns: 1fr auto;
    gap: 1px 8px;
    text-align: left;
    padding: 8px 10px;
    border: 0;
    border-radius: 6px;
    background: transparent;
  }
  .pack:hover {
    background: var(--hover);
  }
  .pack.on {
    background: var(--sel);
  }
  .pack.on::before {
    content: '';
    position: absolute;
    left: 0;
    top: 14px;
    width: 3px;
    height: 16px;
    border-radius: 2px;
    background: var(--accent);
  }
  .pack.plan {
    margin-bottom: 8px;
  }
  .pn {
    font-weight: 600;
  }
  .pd {
    grid-column: 1 / -1;
    font-size: 12px;
  }
  .measuring {
    padding: 8px 10px;
    font-size: 12px;
  }
  .main {
    container-type: inline-size;
    position: relative;
    display: grid;
    grid-template-rows: auto 32px 1fr;
    min-height: 0;
    min-width: 0;
  }
  .mh {
    display: flex;
    justify-content: space-between;
    align-items: flex-end;
    gap: 16px;
    padding: 18px 16px 12px;
  }
  h3 {
    margin: 0;
    font: 600 16px/22px var(--display);
  }
  .mh p {
    margin: 2px 0 0;
    font-size: 12px;
  }
  .thead,
  .row {
    display: grid;
    grid-template-columns: 32px minmax(0, 1fr) 84px 96px;
    gap: 0 10px;
    align-items: center;
    padding: 0 16px 0 8px;
  }
  .thead {
    font-size: 12px;
    color: var(--text3);
    border-bottom: 1px solid var(--stroke);
  }
  .thead > span:first-child,
  .row > span:first-child {
    display: grid;
    place-items: center;
  }
  .rows {
    overflow: auto;
    padding: 4px 4px 80px;
  }
  .row {
    min-height: 48px;
    border-radius: 4px;
    padding-top: 6px;
    padding-bottom: 6px;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.on {
    background: var(--sel);
  }
  .row.art {
    grid-template-columns: 32px minmax(0, 1fr) 110px 96px;
  }
  .thead.art {
    grid-template-columns: 32px minmax(0, 1fr) 110px 96px;
  }
  @container (max-width: 480px) {
    .thead,
    .row,
    .row.art,
    .thead.art {
      grid-template-columns: 32px minmax(0, 1fr) 88px;
    }
    .c-opt {
      display: none;
    }
  }
  .nm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px 8px;
    min-width: 0;
  }
  .nm b {
    font-weight: 600;
  }
  .sub {
    flex-basis: 100%;
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row .chk:disabled {
    opacity: 0.35;
    cursor: not-allowed;
  }
  .shield {
    color: var(--text3);
    display: inline-grid;
  }
  .stale {
    color: var(--warn);
  }
  .r {
    text-align: right;
  }
  .empty {
    padding: 24px 16px;
  }
  .error {
    margin: 16px;
    display: flex;
    gap: 8px;
    color: var(--bad);
  }
  .skeleton {
    padding: 24px 16px;
    display: grid;
    gap: 10px;
  }
  .sk {
    height: 40px;
    border-radius: 6px;
    background: linear-gradient(90deg, var(--layer2), var(--sel), var(--layer2));
    background-size: 200% 100%;
    animation: shimmer 1.4s linear infinite;
  }
  @keyframes shimmer {
    to {
      background-position: -200% 0;
    }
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
    align-items: flex-start;
  }
  .inspect p {
    margin: 0;
  }
  .small {
    font-size: 12px;
  }
  h4 {
    margin: 0;
    font: 600 16px/22px var(--display);
  }
  dl {
    margin: 4px 0 0;
    display: grid;
    gap: 2px;
  }
  dt {
    font-size: 12px;
    color: var(--text3);
    margin-top: 8px;
  }
  dd {
    margin: 0;
    color: var(--text2);
    word-break: break-word;
  }
  code {
    font-family: var(--mono);
    font-size: 12px;
    padding: 1px 4px;
    border-radius: 3px;
    background: var(--sel);
  }
  .paths {
    display: grid;
    gap: 4px;
    width: 100%;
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
  .details {
    flex: none; /* it scrolls, so the column would squash it to nothing */
    width: 100%;
    display: grid;
    max-height: 260px;
    overflow: auto;
  }
  .steps {
    width: 100%;
    display: grid;
    gap: 6px;
  }
  .step {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 2px 6px;
    align-items: center;
  }
  .step code {
    word-break: break-all;
  }
  .step .small {
    grid-column: 1 / -1;
  }
  .det {
    display: grid;
    grid-template-columns: 1fr auto;
    gap: 0 8px;
    padding: 6px 0;
    border-bottom: 1px solid var(--stroke);
    font-size: 12px;
  }
  .note {
    font-size: 11px;
  }
  .come {
    grid-column: 1 / -1;
    color: var(--good);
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
    gap: 16px;
  }
  .groups {
    display: grid;
    gap: 12px;
  }
  .grp {
    padding: 12px;
    border-radius: 6px;
    background: var(--layer2);
    display: grid;
    gap: 6px;
  }
  .grp p {
    margin: 0;
    font-size: 12px;
  }
  .gh {
    display: flex;
    justify-content: space-between;
  }
  .gl {
    font-size: 12px;
    color: var(--text2);
  }
  p.note.warn {
    align-items: flex-start;
    color: var(--warn);
  }
  p.note {
    display: flex;
    gap: 8px;
    align-items: center;
    margin: 0;
    font-size: 12px;
    color: var(--text2);
  }
  .dlg-actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .results {
    display: grid;
    max-height: 360px;
    overflow: auto;
  }
  .res {
    display: grid;
    grid-template-columns: 20px 1fr auto;
    gap: 10px;
    align-items: start;
    padding: 8px 0;
    border-bottom: 1px solid var(--stroke);
  }
  .st {
    display: grid;
    place-items: center;
    height: 18px;
    color: var(--text3);
  }
  .st.done {
    color: var(--good);
  }
  .st.failed {
    color: var(--bad);
  }
  .st.opened {
    color: var(--accent);
  }
  .st.skipped,
  .st.unknown {
    color: var(--warn);
  }
  .rn {
    display: grid;
  }
  .rd {
    font-size: 12px;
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
  .sys-card {
    margin: 12px 10px 8px;
    padding: 10px 12px;
    border-radius: 6px;
    background: var(--card);
    border: 1px solid var(--stroke);
    font-size: 12px;
    display: grid;
    gap: 4px;
  }
  .sc-title {
    font-weight: 600;
    margin-bottom: 2px;
  }
  .sc-row {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .sc-note {
    margin: 4px 0 0;
    font-size: 11px;
    line-height: 1.35;
  }
  .wof-acts {
    display: grid;
    gap: 6px;
    margin-top: 8px;
  }
</style>
