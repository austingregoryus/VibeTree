<script>
  import { api, bytes, count, pct, CAT, AGE, AGE_UNKNOWN } from '../api.js';

  let { focus, version } = $props();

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
  const ages = $derived(b ? b.ages.map((v, i) => ({ v, name: AGE[i]?.name ?? 'Unknown', color: AGE[i]?.color ?? AGE_UNKNOWN })) : []);
  const ageMax = $derived(Math.max(1, ...ages.map((a) => a.v)));
  const extMax = $derived(b?.exts[0]?.bytes || 1);
</script>

{#if b}
  <div class="types-wrap"><div class="types">
    <section>
      <h3>By type</h3>
      <div class="stack" aria-hidden="true">
        {#each cats as c (c.i)}<i style="flex:{c.v};background:{c.color}" title="{c.name}: {bytes(c.v)}"></i>{/each}
      </div>
      <div class="cats">
        {#each cats as c (c.i)}
          <div class="cat"><i style="background:{c.color}"></i><span>{c.name}</span><span class="num">{bytes(c.v)}</span><span class="num muted">{pct(c.v, total).toFixed(1)}%</span></div>
        {/each}
      </div>
    </section>

    <section>
      <h3>By last change</h3>
      <div class="ages">
        {#each ages as a}
          <div class="age">
            <span>{a.name}</span>
            <span class="abar"><i style="width:{pct(a.v, ageMax)}%;background:{a.color}"></i></span>
            <span class="num r">{bytes(a.v)}</span>
          </div>
        {/each}
      </div>
    </section>

    <section class="wide">
      <h3>Largest extensions</h3>
      <div class="exts">
        <div class="ext head muted"><span>Extension</span><span></span><span class="r">Files</span><span class="r">Size</span></div>
        {#each b.exts as e (e.ext)}
          <div class="ext">
            <span><i style="background:{CAT[e.cat]?.color}"></i>{e.ext === '(none)' ? 'No extension' : '.' + e.ext}</span>
            <span class="ebar"><i style="width:{pct(e.bytes, extMax)}%"></i></span>
            <span class="num r muted">{count(e.files)}</span>
            <span class="num r">{bytes(e.bytes)}</span>
          </div>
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
    gap: 6px;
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
  .ext span:first-child {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .ext.head {
    font-size: 12px;
  }
</style>
