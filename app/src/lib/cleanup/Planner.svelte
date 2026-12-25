<script>
  // "Free up space": says how much, gets a least-regret-first selection. It only ticks boxes;
  // the review dialog in Cleanup is still the one place anything is removed from.
  import Icon from '../Icon.svelte';
  import { bytes, plural, pct } from '../api.js';
  import { app } from '../state.svelte.js';
  import { rowKeys } from '../a11y.js';
  import { adds, pick, reach, goals, total } from './plan.js';

  let { plan, loading, has, toggle, choose, focused, onfocus, disks = null, ondisks, goal = $bindable(0) } = $props();

  const GB = 1024 ** 3;
  const LEVEL = {
    safe: ['Nothing to miss', 'Caches that fill up again by themselves when a tool needs them.'],
    rebuild: ['One command away', 'Build folders of projects nobody has changed for three months.'],
    smaller: ['Same files, less room', 'Compressed in place, or kept in OneDrive only. Sizes are estimates.'],
    yours: ['Your call', 'VibeTree never picks these for you: they are gone for good, big to download again, or still in use.'],
  };
  const LEVELS = Object.keys(LEVEL);
  const FIRST = 8; // rows shown per level before "Show all"

  const steps = $derived(plan?.steps ?? []);
  const most = $derived(reach(steps));
  const byLevel = $derived(LEVELS.map((l) => [l, steps.filter((s) => s.level === l)]).filter(([, list]) => list.length));
  // What goes to the Recycle Bin or only opens a Windows tool frees nothing yet.
  const now = $derived(steps.filter((s) => !s.later));
  const later = $derived(new Set(steps.filter((s) => s.later).map((s) => s.key)));
  const sum = $derived(total(now, (k) => !later.has(k) && has(k)));
  const about = $derived(now.some((s) => s.about && has(s.key)));
  let open = $state({});

  // `goal` is in bytes and belongs to the page, so it survives a look at another group.
  // Clearing the selection elsewhere also clears the question.
  const asked = $derived(sum ? goal : 0);
  function ask(g) {
    goal = g;
    choose(pick(steps, g));
  }
  const shown = (l, list) => (open[l] ? list : list.slice(0, FIRST));
  const rowIds = $derived(byLevel.flatMap(([l, list]) => shown(l, list).map((s) => s.key)));
  const tabId = $derived(rowIds.includes(focused) ? focused : rowIds[0]);
  const used = $derived(plan ? plan.total - plan.free : 0);
</script>

<div class="planner">
  <header>
    <h3>Free up space{plan ? ` on ${plan.drive}` : ''}</h3>
    {#if plan?.total}
      <div class="drive" role="img" aria-label="{bytes(plan.free)} free now{sum ? `, about ${bytes(plan.free + sum)} after` : ''}">
        <i class="used" style="width:{pct(used - sum, plan.total)}%"></i><i class="gain" style="width:{pct(sum, plan.total)}%"></i>
      </div>
      <p class="legend">
        <span><b class="num">{bytes(plan.free)}</b> free now</span>
        {#if sum}<span class="after"><b class="num">{about ? '~' : ''}{bytes(plan.free + sum)}</b> free after</span>{/if}
      </p>
    {/if}
    {#if plan && most}
      <div class="ask">
        <span id="goal-label">How much do you need?</span>
        <div class="chips" role="group" aria-labelledby="goal-label">
          {#each goals(most) as g (g)}
            <button class="btn small" class:on={asked === g} aria-pressed={asked === g} onclick={() => ask(g)}>{bytes(g, 0)}</button>
          {/each}
          <button class="btn small" class:on={asked === most} aria-pressed={asked === most} onclick={() => ask(most)}>All of it, {bytes(most)}</button>
        </div>
        <label class="slide">
          <span class="sr">Space to free, in GB</span>
          <input type="range" min="0" max={Math.max(1, Math.ceil(most / GB))} step="1" value={Math.round(asked / GB)} aria-valuetext={bytes(asked)} oninput={(e) => ask(Math.min(most, +e.currentTarget.value * GB))} />
        </label>
      </div>
      <p class="muted say" aria-live="polite">
        {#if asked}VibeTree picked what you would miss least. Change anything below, then review.{:else}Say how much, and VibeTree picks what you would miss least. Nothing is removed until you review it.{/if}
      </p>
    {/if}
    {#if plan && !plan.scanned && !app.scanning}
      <p class="hint"><Icon name="disk" size={14} /><span>Only caches so far. <button class="link" onclick={() => (app.view = 'disk')}>Scan {plan.drive}</button> to find build folders, old installers and folders worth compressing too.</span></p>
    {/if}
  </header>

  <div class="rows" role="grid" aria-label="What could go">
    {#if !plan}
      <p class="muted empty">{loading ? 'Measuring what could go…' : "VibeTree couldn't put a plan together. Measure again with the button beside Cleanup."}</p>
    {:else if !steps.length}
      <p class="muted empty">Nothing worth removing was found on {plan.drive}.</p>
    {/if}
    {#each byLevel as [l, list] (l)}
      <div class="lh" role="row">
        <span role="gridcell"><b>{LEVEL[l][0]}</b> <span class="muted">{LEVEL[l][1]}</span></span>
      </div>
      {#each shown(l, list) as s (s.key)}
        {@const extra = adds(s, (k) => k !== s.key && has(k))}
        <!-- svelte-ignore a11y_click_events_have_key_events (rowKeys handles keys) -->
        <div class="row" class:on={focused === s.key} data-row={s.key} role="row" aria-selected={has(s.key)} tabindex={tabId === s.key ? 0 : -1} onclick={() => onfocus(s.key)} onfocus={() => onfocus(s.key)} onkeydown={(e) => rowKeys(e, { toggle: () => toggle(s.key), open: () => onfocus(s.key), move: (id) => onfocus(id) })}>
          <span role="gridcell"><input type="checkbox" class="chk" tabindex="-1" checked={has(s.key)} onclick={(e) => (e.stopPropagation(), toggle(s.key))} aria-label="Select {s.name}" /></span>
          <span class="nm" role="gridcell">
            <b>{s.name}</b>{#if s.admin}<span class="shield" title="Needs administrator rights"><Icon name="shield" size={13} /></span>{/if}
            <span class="sub muted" title={s.path || undefined}>{s.cost}</span>
          </span>
          <span class="num r" role="gridcell" title={extra < s.bytes ? `${bytes(s.bytes)} alone; the rest is inside something already picked` : undefined}>{s.about ? '~' : ''}{bytes(extra)}</span>
        </div>
      {/each}
      {#if list.length > FIRST && !open[l]}
        <button class="more link" onclick={() => (open[l] = true)}>Show {plural(list.length - FIRST, 'more item', 'more items')}, {bytes(list.slice(FIRST).reduce((t, s) => t + s.bytes, 0))}</button>
      {/if}
    {/each}
    {#if disks}
      <div class="lh"><b>Trapped in Linux disks</b> <span class="muted">WSL and Docker disk files grow and never shrink by themselves.</span></div>
      <button class="disks" onclick={ondisks}>
        <Icon name="disk" size={16} />
        <span class="nm"><b>{disks.reclaimable ? `About ${bytes(disks.reclaimable)} can come back` : `${bytes(disks.bytes)} in ${plural(disks.n, 'disk file')}`}</b><span class="sub muted">{disks.reclaimable ? `The files take ${bytes(disks.bytes)}. See the steps.` : 'See how to shrink them.'}</span></span>
        <Icon name="chevR" size={14} />
      </button>
    {/if}
  </div>
</div>

<style>
  .planner {
    container-type: inline-size;
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    height: 100%;
    min-height: 0;
  }
  header {
    padding: 18px 16px 14px;
    border-bottom: 1px solid var(--stroke);
    display: grid;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font: 600 20px/28px var(--display);
  }
  p {
    margin: 0;
  }
  .drive {
    display: flex;
    height: 10px;
    border-radius: 5px;
    overflow: hidden;
    background: var(--sel);
  }
  .drive i {
    transition: width 0.2s ease-out;
  }
  .used {
    background: var(--text3);
  }
  .gain {
    background: var(--good);
  }
  .legend {
    display: flex;
    justify-content: space-between;
    font-size: 12px;
    color: var(--text2);
  }
  .after b {
    color: var(--good);
  }
  .ask {
    display: grid;
    grid-template-columns: auto minmax(120px, 1fr);
    gap: 8px 16px;
    align-items: center;
    margin-top: 4px;
  }
  .ask > span {
    grid-column: 1 / -1;
    font-weight: 600;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .chips .on {
    border-color: var(--accent);
    background: var(--sel);
  }
  .slide input {
    width: 100%;
    accent-color: var(--accent);
  }
  .sr {
    position: absolute;
    clip-path: inset(50%);
    width: 1px;
    height: 1px;
    overflow: hidden;
  }
  .say,
  .hint {
    font-size: 12px;
  }
  .hint {
    display: flex;
    gap: 8px;
    align-items: center;
    color: var(--text2);
  }
  .link {
    border: 0;
    padding: 0;
    background: none;
    color: var(--accent);
    font: inherit;
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
  .rows {
    overflow: auto;
    padding: 4px 4px 84px;
  }
  .lh {
    padding: 14px 12px 6px;
    font-size: 12px;
  }
  .lh b {
    font-size: 13px;
    margin-right: 6px;
  }
  .row {
    display: grid;
    grid-template-columns: 32px minmax(0, 1fr) 96px;
    gap: 0 10px;
    align-items: center;
    padding: 6px 12px 6px 4px;
    min-height: 48px;
    border-radius: 4px;
  }
  .row > span:first-child {
    display: grid;
    place-items: center;
  }
  .row:hover,
  .disks:hover {
    background: var(--hover);
  }
  .row.on {
    background: var(--sel);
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
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sub {
    flex-basis: 100%;
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .shield {
    color: var(--text3);
    display: inline-grid;
  }
  .r {
    text-align: right;
  }
  .more {
    margin: 4px 0 4px 46px;
    font-size: 12px;
  }
  .disks {
    display: grid;
    grid-template-columns: 24px minmax(0, 1fr) auto;
    gap: 10px;
    align-items: center;
    width: 100%;
    text-align: left;
    border: 0;
    background: transparent;
    border-radius: 4px;
    padding: 8px 12px;
  }
  .empty {
    padding: 24px 16px;
  }
  @container (max-width: 520px) {
    .ask {
      grid-template-columns: 1fr;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .drive i {
      transition: none;
    }
  }
</style>
