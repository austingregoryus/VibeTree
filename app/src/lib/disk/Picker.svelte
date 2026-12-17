<script>
  import { open } from '@tauri-apps/plugin-dialog';
  import Icon from '../Icon.svelte';
  import { api, inTauri, bytes, pct, errText } from '../api.js';
  import { app, startScan, setTree, toast } from '../state.svelte.js';

  let { onclose = null } = $props();

  const vols = $derived(app.env?.volumes ?? []);
  let fast = $state(true);

  const canFast = (v) => v.fs === 'NTFS' && v.kind !== 'network';

  async function pickFolder() {
    if (!inTauri) return startScan('C:\\Users\\alex', false);
    const dir = await open({ directory: true, title: 'Choose a folder to scan' });
    if (dir) startScan(dir, false);
  }

  async function pickSnapshot() {
    if (!inTauri) return;
    const f = await open({ title: 'Open a saved scan', filters: [{ name: 'VibeTree scan', extensions: ['vts'] }] });
    if (!f) return;
    try {
      setTree(await api.openSnapshot(f));
      onclose?.();
    } catch (e) {
      toast(errText(e), 'bad');
    }
  }
</script>

<div class="picker">
  <div class="head">
    <div>
      <h1>What should VibeTree look at?</h1>
      <p class="muted">Pick a drive to see where its space went. Nothing is changed until you ask.</p>
    </div>
    {#if onclose}<button class="btn subtle" onclick={onclose}><Icon name="chevL" size={14} />Back to {app.summary.meta.root_path}</button>{/if}
  </div>

  {#if app.scanError}
    <div class="error" role="alert"><Icon name="warn" size={16} /><span>{app.scanError}</span></div>
  {/if}

  <div class="grid">
    {#each vols as v (v.root)}
      {@const used = v.total - v.free}
      <button class="vol" onclick={() => startScan(v.root, fast && canFast(v))}>
        <div class="vtop">
          <Icon name={v.kind === 'network' ? 'network' : v.kind === 'removable' ? 'usb' : 'disk'} size={22} />
          <div class="vname">
            <b>{v.label || (v.kind === 'network' ? 'Network share' : 'Local Disk')}</b>
            <span class="muted">{v.root}</span>
          </div>
          <span class="badge">{v.fs}</span>
        </div>
        <div class="bar" aria-hidden="true"><i style="width:{pct(used, v.total)}%" class:full={pct(used, v.total) > 90}></i></div>
        <div class="vfoot">
          <span><b class="num">{bytes(used)}</b> <span class="muted">used of {bytes(v.total)}</span></span>
          <span class="muted">{bytes(v.free)} free</span>
        </div>
        <div class="how">
          {#if fast && canFast(v)}
            <Icon name="bolt" size={13} /><span>{app.env?.elevated ? 'Fast scan' : 'Fast scan · asks for administrator'}</span>
          {:else}
            <Icon name="folder" size={13} /><span>Folder scan</span>
          {/if}
        </div>
      </button>
    {/each}
  </div>

  <div class="foot">
    <label class="fast">
      <input type="checkbox" class="chk" bind:checked={fast} />
      <span>
        <b>Fast scan on NTFS drives</b>
        <span class="muted">Reads the drive's file table directly — usually under a minute for a whole drive, and it sees folders a normal scan can't open.{app.env?.elevated ? '' : ' Windows asks for administrator approval once.'}</span>
      </span>
    </label>
    <div class="other">
      <button class="btn" onclick={pickFolder}><Icon name="folder" size={15} />Scan a folder…</button>
      <button class="btn" onclick={pickSnapshot} disabled={!inTauri}><Icon name="open" size={15} />Open a saved scan…</button>
    </div>
  </div>
</div>

<style>
  .picker {
    height: 100%;
    overflow: auto;
    padding: 40px 48px;
    display: flex;
    flex-direction: column;
    gap: 24px;
  }
  .picker > :global(*) {
    width: 100%;
    max-width: 1180px;
  }
  .head {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 16px;
  }
  h1 {
    font: 600 28px/36px var(--display);
    margin: 0 0 6px;
  }
  p {
    margin: 0;
  }
  .error {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 12px 14px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--bad) 12%, transparent);
    color: var(--text);
    border: 1px solid color-mix(in srgb, var(--bad) 35%, transparent);
  }
  .error :global(svg) {
    color: var(--bad);
    margin-top: 1px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(270px, 1fr));
    gap: 12px;
  }
  .vol {
    text-align: left;
    padding: 16px;
    border-radius: 8px;
    border: 1px solid var(--stroke);
    background: var(--layer2);
    display: grid;
    gap: 12px;
    transition: border-color 0.12s, background 0.12s;
  }
  .vol:hover {
    border-color: var(--stroke2);
    background: color-mix(in srgb, var(--layer2), var(--text) 3%);
  }
  .vol:active {
    transform: scale(0.995);
  }
  .vtop {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .vname {
    flex: 1;
    display: grid;
    min-width: 0;
  }
  .vname b {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bar {
    height: 6px;
    border-radius: 3px;
    background: var(--sel);
    overflow: hidden;
  }
  .bar i {
    display: block;
    height: 100%;
    background: var(--accent);
    border-radius: 3px;
  }
  .bar i.full {
    background: var(--warn);
  }
  .vfoot {
    display: flex;
    justify-content: space-between;
    font-size: 12px;
  }
  .vfoot b {
    font-weight: 600;
  }
  .how {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--text3);
    border-top: 1px solid var(--stroke);
    padding-top: 10px;
  }
  .foot {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 24px;
    flex-wrap: wrap;
  }
  .fast {
    display: flex;
    gap: 12px;
    max-width: 620px;
  }
  .fast .chk {
    margin-top: 2px;
  }
  .fast > span {
    display: grid;
    gap: 2px;
  }
  .fast b {
    font-weight: 600;
  }
  .fast .muted {
    font-size: 12px;
  }
  .other {
    display: flex;
    gap: 8px;
  }
</style>
