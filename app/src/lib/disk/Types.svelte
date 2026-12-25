<script>
  import { tick } from 'svelte';
  import { api, bytes, count, pct, nowUnix, CAT, AGE, AGE_UNKNOWN } from '../api.js';
  import TopFiles from './TopFiles.svelte';
  import { countsKnown } from './actions.js';

  let { focus, version, selected, onselect, onmenu } = $props();

  let b = $state(null);
  let failed = $state(false);
  $effect(() => {
    const f = focus;
    void version;
    failed = false;
    api.breakdown(f).then(
      (r) => f === focus && (b = r),
      () => f === focus && ((b = null), (failed = true)),
    );
  });

  const total = $derived(b ? b.cats.reduce((s, x) => s + x, 0) : 0);
  const cats = $derived(b ? b.cats.map((v, i) => ({ i, v, ...CAT[i] })).filter((c) => c.v > 0).sort((x, y) => y.v - x.v) : []);
  const ages = $derived(b ? b.ages.map((v, i) => ({ i, v, name: AGE[i]?.name ?? 'Unknown', color: AGE[i]?.color ?? AGE_UNKNOWN })) : []);
  const ageMax = $derived(Math.max(1, ...ages.map((a) => a.v)));
  const extMax = $derived(b?.exts[0]?.bytes || 1);

  // The desktop app names an extension's category; the sample data numbers it like CAT.
  const KINDS = ['Video', 'Image', 'Audio', 'Doc', 'Archive', 'Code', 'System', 'Model', 'Other'];
  const catOf = (c) => (typeof c === 'number' ? c : KINDS.indexOf(c));
  const extName = (e) => (e === '(none)' ? 'No extension' : `.${e}`);

  // These two follow analyze.rs, so a row lists the files it counted.
  function ageOf(mtime) {
    if (mtime <= 0) return AGE.length;
    const days = Math.floor((nowUnix() - mtime) / 86400);
    const i = [7, 30, 90, 365, 730].findIndex((d) => days <= d);
    return i < 0 ? 5 : i;
  }
  function extOf(name) {
    const dot = name.lastIndexOf('.');
    return dot <= 0 || dot + 1 === name.length || name.length - dot > 12 ? '(none)' : name.slice(dot + 1).toLowerCase();
  }

  // The row opened as a list of files: { by: 'cat' | 'age' | 'ext', key }.
  let picked = $state(null);
  let back = null; // the row to return to
  let wrap = $state();
  const filter = $derived.by(() => {
    if (!picked || !b) return null;
    const { by, key } = picked;
    if (by === 'cat') return { name: CAT[key].name, bytes: b.cats[key], match: (n) => n.cat === key };
    if (by === 'age') return { name: `Last changed: ${ages[key].name.toLowerCase()}`, bytes: b.ages[key], match: (n) => ageOf(n.mtime) === key };
    return { name: extName(key), bytes: b.exts.find((e) => e.ext === key)?.bytes ?? 0, match: (n) => extOf(n.name) === key };
  });
  function open(by, key) {
    back = `${by}:${key}`;
    picked = { by, key };
  }
  async function close() {
    picked = null;
    await tick();
    wrap?.querySelector(`[data-row="${CSS.escape(back)}"]`)?.focus();
  }
</script>

{#if filter}
  <TopFiles {focus} {version} {selected} {filter} {onselect} {onmenu} onback={close} />
{:else if b}
  <div class="types-wrap" bind:this={wrap}><div class="types">
    <section>
      <h3>By type</h3>
      <div class="stack" aria-hidden="true">
        {#each cats as c (c.i)}<i style="flex:{c.v};background:{c.color}" title="{c.name}: {bytes(c.v)}"></i>{/each}
      </div>
      <div class="cats">
        {#each cats as c (c.i)}
          <button class="cat line" data-row="cat:{c.i}" title="Show the largest files" onclick={() => open('cat', c.i)}><i style="background:{c.color}"></i><span>{c.name}</span><span class="num">{bytes(c.v)}</span><span class="num muted">{pct(c.v, total).toFixed(1)}%</span></button>
        {/each}
      </div>
    </section>

    <section>
      <h3>By last change</h3>
      <div class="ages">
        {#each ages as a (a.i)}
          <button class="age line" data-row="age:{a.i}" title={a.v ? 'Show the largest files' : undefined} disabled={!a.v} onclick={() => open('age', a.i)}>
            <span>{a.name}</span>
            <span class="abar"><i style="width:{pct(a.v, ageMax)}%;background:{a.color}"></i></span>
            <span class="num r">{bytes(a.v)}</span>
          </button>
        {/each}
      </div>
    </section>

    <section class="wide">
      <h3>Largest extensions</h3>
      <div class="exts" class:nofiles={!countsKnown()}>
        <div class="ext head muted"><span>Extension</span><span></span><span class="r files">Files</span><span class="r">Size</span></div>
        {#each b.exts as e (e.ext)}
          <button class="ext line" data-row="ext:{e.ext}" title="Show the largest files" onclick={() => open('ext', e.ext)}>
            <span><i style="background:{CAT[catOf(e.cat)]?.color}"></i>{extName(e.ext)}</span>
            <span class="ebar"><i style="width:{pct(e.bytes, extMax)}%"></i></span>
            <span class="num r muted files">{count(e.files)}</span>
            <span class="num r">{bytes(e.bytes)}</span>
          </button>
        {/each}
      </div>
    </section>
  </div></div>
{:else}
  <p class="muted" style="padding:16px">{failed ? "Couldn't add up this folder." : 'Adding it up…'}</p>
{/if}

<style>
  .types-wrap {
    container-type: inline-size;
    height: 100%;
    overflow: auto;
  }
  .types {
    padding: 16px 16px 24px;
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 28px 32px;
    align-content: start;
  }
  @container (max-width: 620px) {
    .types {
      grid-template-columns: 1fr;
    }
  }
  .cat span:nth-child(2) {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .wide {
    grid-column: 1 / -1;
  }
  h3 {
    margin: 0 0 12px;
    font: 600 14px/20px var(--display);
  }
  .stack {
    display: flex;
    height: 14px;
    border-radius: 3px;
    overflow: hidden;
    gap: 1px;
    margin-bottom: 12px;
  }
  .cats,
  .ages {
    display: grid;
  }
  /* A row that opens its files. The padding reaches past the text, so the columns still line up. */
  .line {
    width: auto;
    margin: 0 -8px;
    padding: 0 8px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    text-align: left;
    min-height: 24px;
  }
  .line:hover:not(:disabled) {
    background: var(--hover);
  }
  .nofiles .files {
    display: none;
  }
  .cat {
    display: grid;
    grid-template-columns: 10px minmax(0, 1fr) auto 52px;
    gap: 10px;
    align-items: center;
  }
  .cat i,
  .ext i {
    width: 10px;
    height: 10px;
    border-radius: 2px;
    display: inline-block;
  }
  .cat .muted {
    text-align: right;
  }
  .age {
    display: grid;
    grid-template-columns: 96px 1fr 76px;
    gap: 10px;
    align-items: center;
  }
  .abar,
  .ebar {
    height: 10px;
    border-radius: 2px;
    background: var(--sel);
    overflow: hidden;
  }
  .abar i,
  .ebar i {
    display: block;
    height: 100%;
    border-radius: 2px;
  }
  .ebar i {
    background: var(--accent);
    opacity: 0.7;
  }
  .r {
    text-align: right;
  }
  .exts {
    display: grid;
  }
  .ext {
    display: grid;
    grid-template-columns: minmax(90px, 200px) minmax(40px, 1fr) 64px 84px;
    gap: 12px;
    align-items: center;
    height: 28px;
    border-bottom: 1px solid var(--stroke);
  }
  .exts .line {
    border-radius: 0;
  }
  .nofiles .ext {
    grid-template-columns: minmax(90px, 200px) minmax(40px, 1fr) 84px;
  }
  .ext span:first-child {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .ext.head {
    font-size: 12px;
  }
</style>
