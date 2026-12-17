<script>
  import Icon from '../Icon.svelte';
  import { api, bytes, count, pct } from '../api.js';
  import { app } from '../state.svelte.js';

  const s = $derived(app.scanning);
  const p = $derived(s?.progress);
  const vol = $derived(app.env?.volumes.find((v) => s && s.target.toLowerCase().startsWith(v.root.toLowerCase())));
  const used = $derived(vol ? vol.total - vol.free : 0);

  const PHASE = {
    walk: 'Reading folders',
    approve: 'Waiting for administrator approval',
    table: 'Reading the file table',
    build: 'Building the map',
  };

  // Fast scans know their total. Folder scans are measured against the drive's used space,
  // which is an estimate (the scan may not cover the whole drive), so it is marked as one.
  const fraction = $derived(!p ? 0 : p.records_total ? pct(p.records, p.records_total) : used && s.target.length <= 3 ? pct(p.bytes, used) : 0);
  const estimated = $derived(!p?.records_total);
  let cancelling = $state(false);

  async function cancel() {
    cancelling = true;
    await api.cancelScan();
  }
</script>

<div class="wrap">
  <div class="card" aria-live="polite">
    <div class="title">
      <Icon name={s.fast ? 'bolt' : 'folder'} size={20} />
      <h2>Scanning {s.target}</h2>
    </div>
    <p class="phase muted">{cancelling ? 'Stopping…' : PHASE[p?.phase ?? (s.fast ? 'approve' : 'walk')]}</p>

    <div class="bar" class:indet={!fraction} role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(fraction)}>
      <i style="width:{fraction || 30}%"></i>
    </div>

    <div class="stats">
      {#if p?.records_total}
        <div><b class="num">{count(p.records)}</b><span class="muted">of {count(p.records_total)} records</span></div>
        <div><b class="num">{Math.round(fraction)}%</b><span class="muted">done</span></div>
      {:else}
        <div><b class="num">{count(p?.files ?? 0)}</b><span class="muted">files</span></div>
        <div><b class="num">{count(p?.dirs ?? 0)}</b><span class="muted">folders</span></div>
        <div><b class="num">{bytes(p?.bytes ?? 0)}</b><span class="muted">{estimated && fraction ? `≈ ${Math.round(fraction)}% of used space` : 'found'}</span></div>
      {/if}
    </div>

    {#if p?.current}
      <div class="current num" title={p.current}>{p.current.length > 84 ? "…" + p.current.slice(-83) : p.current}</div>
    {/if}

    {#if p?.phase === 'approve'}
      <p class="hint muted">Approve the Windows prompt to read the file table. If you'd rather not, cancel and turn off fast scan.</p>
    {/if}

    <button class="btn" onclick={cancel} disabled={cancelling}><Icon name="stop" size={14} />Cancel</button>
  </div>
</div>

<style>
  .wrap {
    height: 100%;
    display: grid;
    place-items: center;
    padding: 24px;
  }
  .card {
    width: min(560px, 100%);
    display: grid;
    gap: 16px;
    justify-items: start;
  }
  .title {
    display: flex;
    align-items: center;
    gap: 10px;
    color: var(--accent);
  }
  h2 {
    margin: 0;
    font: 600 22px/28px var(--display);
    color: var(--text);
  }
  .phase {
    margin: -8px 0 0;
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
  .stats {
    display: flex;
    gap: 36px;
  }
  .stats div {
    display: grid;
  }
  .stats b {
    font: 600 20px/28px var(--mono);
    font-variant-numeric: tabular-nums;
  }
  .stats span {
    font-size: 12px;
  }
  .current {
    width: 100%;
    color: var(--text3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hint {
    margin: 0;
    font-size: 12px;
  }
</style>
