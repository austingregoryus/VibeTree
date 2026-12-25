<script>
  // Canvas treemap. Layout comes from Rust as packed rects (see treemap.rs); this file
  // only draws, labels and hit-tests. Two canvases: the map, and an overlay for hover and
  // selection so moving the mouse never repaints 60k rects.
  import { onMount, untrack } from 'svelte';
  import { api, decodeRects, CAT, SMALL, AGE, AGE_UNKNOWN, K_FILE, K_DIR_HEADER, K_DIR_INSET, K_DIR_LEAF, K_REST, bytes, pct, date, plural } from '../api.js';
  import { countsKnown } from './actions.js';

  const FOLDER = '#5C5F67'; // a folder not drawn open, when nothing says what is in it

  let { focus, lens = 'type', depth = 4, version = 0, selected = null, onselect, onzoom, onmenu } = $props();

  let wrap, mapCanvas, overCanvas;
  let w = $state(0),
    h = $state(0);
  let rects = $state.raw([]);
  let loading = $state(false);
  let hoverRect = $state(null); // rect under cursor (drives overlay redraw)
  let hover = $state(null); // { r, x, y } (drives tooltip position)
  let names = new Map(); // id → node dto
  let paths = new Map();
  let hoverPath = $state('');
  let focusAlloc = $state(0);
  let focusName = $state('');
  let accentCache = '';
  let theme = $state(0); // bumped when Windows switches between light and dark

  onMount(() => {
    accentCache = css('--accent');
    const scheme = matchMedia('(prefers-color-scheme: light)');
    const onscheme = () => {
      accentCache = '';
      theme++;
    };
    scheme.addEventListener('change', onscheme);
    const ro = new ResizeObserver(([e]) => {
      const nw = Math.floor(e.contentRect.width);
      const nh = Math.floor(e.contentRect.height);
      // Ignore 0x0 emitted when the Disk pane is hidden (display: none).
      if (nw < 20 || nh < 20) return;
      w = nw;
      h = nh;
    });
    ro.observe(wrap);
    return () => {
      ro.disconnect();
      scheme.removeEventListener('change', onscheme);
    };
  });

  // Fetch layout when the inputs change (resize debounced).
  let seq = 0;
  $effect(() => {
    const args = [focus, w, h, depth, version];
    if (w < 20 || h < 20) return;
    const my = ++seq;
    loading = true;
    const t = setTimeout(async () => {
      try {
        const [buf, root] = await Promise.all([api.treemap(focus, w, h, depth), api.node(focus)]);
        if (my !== seq) return;
        if (args[4] !== lastVersion) {
          names.clear();
          paths.clear();
          lastVersion = args[4];
        }
        focusAlloc = root.alloc;
        focusName = root.name;
        const rs = decodeRects(buf);
        await loadNames(rs);
        if (my !== seq) return;
        rects = rs;
      } catch {
        if (my === seq) rects = [];
      } finally {
        if (my === seq) loading = false;
      }
    }, 40);
    return () => clearTimeout(t);
  });
  let lastVersion = -1;

  const labelable = (r) => (r.kind === K_DIR_HEADER ? r.w >= 50 : (r.kind === K_FILE || r.kind === K_DIR_LEAF) && r.w >= 44 && r.h >= 26);

  async function loadNames(rs) {
    const want = [];
    for (const r of rs) if (r.kind !== K_REST && labelable(r) && !names.has(r.id)) want.push(r.id);
    for (let i = 0; i < want.length; i += 4000) {
      const got = await api.nodes(want.slice(i, i + 4000));
      for (const n of got) names.set(n.id, n);
    }
  }

  function css(name) {
    return getComputedStyle(wrap).getPropertyValue(name).trim();
  }

  function color(r) {
    if (r.kind === K_REST) return SMALL;
    if (lens === 'age') return r.age === 255 ? AGE_UNKNOWN : AGE[r.age]?.color ?? AGE_UNKNOWN;
    if (r.kind === K_FILE) return CAT[r.cat]?.color ?? CAT[8].color;
    // A folder carries the type that takes the most space in it, or 255.
    return CAT[r.cat] ? mix(CAT[r.cat].color, FOLDER, 0.18) : FOLDER;
  }

  // Folders are a little greyer than files of the same type, so the two still tell apart.
  const mixes = new Map();
  function mix(a, b, t) {
    const key = a + b + t;
    if (!mixes.has(key)) {
      const ch = (i) => Math.round(parseInt(a.slice(i, i + 2), 16) * (1 - t) + parseInt(b.slice(i, i + 2), 16) * t);
      mixes.set(key, '#' + [1, 3, 5].map((i) => ch(i).toString(16).padStart(2, '0')).join(''));
    }
    return mixes.get(key);
  }

  let hatch;
  function hatchPattern(ctx, dpr) {
    if (hatch) return hatch;
    const c = document.createElement('canvas');
    c.width = c.height = 6 * dpr;
    const g = c.getContext('2d');
    g.fillStyle = SMALL;
    g.fillRect(0, 0, c.width, c.height);
    g.strokeStyle = 'rgba(255,255,255,0.09)';
    g.lineWidth = dpr;
    g.beginPath();
    g.moveTo(0, c.height);
    g.lineTo(c.width, 0);
    g.stroke();
    hatch = ctx.createPattern(c, 'repeat');
    return hatch;
  }

  // Label ink per block: the near-black first, else white, else pure black, whichever clears
  // WCAG 4.5:1 on that block's colour. Pure black and white always do between them.
  const inks = new Map();
  function lum(hex) {
    const c = [1, 3, 5].map((i) => {
      const v = parseInt(hex.slice(i, i + 2), 16) / 255;
      return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  }
  function inkFor(bg) {
    let ink = inks.get(bg);
    if (!ink) {
      const l = lum(bg);
      const ratio = (o) => (Math.max(l, lum(o)) + 0.05) / (Math.min(l, lum(o)) + 0.05);
      ink = ['#161616', '#ffffff', '#000000'].find((o) => ratio(o) >= 4.5) ?? '#000000';
      inks.set(bg, ink);
    }
    return ink;
  }

  function fit(ctx, text, max) {
    if (ctx.measureText(text).width <= max) return text;
    let lo = 0,
      hi = text.length;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (ctx.measureText(text.slice(0, mid) + '…').width <= max) lo = mid;
      else hi = mid - 1;
    }
    return lo < 2 ? '' : text.slice(0, lo) + '…';
  }

  // Repaint the map when rects, lens or the Windows theme change.
  $effect(() => {
    void theme;
    const rs = rects;
    const l = lens;
    if (!mapCanvas || !w) return;
    draw(rs, l);
  });

  function draw(rs) {
    const dpr = window.devicePixelRatio || 1;
    mapCanvas.width = overCanvas.width = Math.round(w * dpr);
    mapCanvas.height = overCanvas.height = Math.round(h * dpr);
    const ctx = mapCanvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const layer = css('--layer');
    const header = css('--layer2');
    const stroke = css('--stroke2');
    const text2 = css('--text2');
    ctx.fillStyle = layer;
    ctx.fillRect(0, 0, w, h);
    ctx.textBaseline = 'middle';
    const font = css('--font');
    for (const r of rs) {
      if (r.w < 0.5 || r.h < 0.5) continue;
      if (r.kind === K_DIR_HEADER) {
        ctx.fillStyle = depthShade(header, r.depth);
        ctx.fillRect(r.x, r.y, r.w, r.h);
        ctx.strokeStyle = stroke;
        ctx.lineWidth = 1;
        ctx.strokeRect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1);
        const n = names.get(r.id);
        if (n) {
          ctx.font = `600 11px ${font}`;
          ctx.fillStyle = text2;
          const size = bytes(n.alloc);
          const sw = ctx.measureText(size).width;
          const room = r.w - 14;
          if (room > sw + 30) {
            ctx.fillText(fit(ctx, n.name, room - sw - 10), r.x + 6, r.y + 9.5);
            ctx.font = `11px ${font}`;
            ctx.fillText(size, r.x + r.w - 6 - sw, r.y + 9.5);
          } else ctx.fillText(fit(ctx, n.name, room), r.x + 6, r.y + 9.5);
        }
        continue;
      }
      if (r.kind === K_DIR_INSET) {
        ctx.fillStyle = depthShade(header, r.depth);
        ctx.fillRect(r.x, r.y, r.w, r.h);
        continue;
      }
      const fill = r.kind === K_REST ? null : color(r);
      ctx.fillStyle = fill ? fill : hatchPattern(ctx, 1);
      const gap = r.w > 3 && r.h > 3 ? 1 : 0;
      ctx.fillRect(r.x, r.y, r.w - gap, r.h - gap);
      if (r.kind !== K_REST && labelable(r)) {
        const n = names.get(r.id);
        if (!n) continue;
        ctx.save();
        ctx.beginPath();
        ctx.rect(r.x, r.y, r.w - 1, r.h - 1);
        ctx.clip();
        const ink = inkFor(fill);
        ctx.fillStyle = ink;
        ctx.font = `600 12px ${font}`;
        const max = r.w - 12;
        const big = r.h >= 40;
        ctx.fillText(fit(ctx, n.name + (r.kind === K_DIR_LEAF ? '\\' : ''), max), r.x + 6, r.y + (big ? 13 : r.h / 2));
        if (big) {
          ctx.font = `12px ${font}`;
          ctx.fillStyle = ink; // same ink, lighter weight: alpha would break the contrast floor
          ctx.fillText(fit(ctx, bytes(n.alloc), max), r.x + 6, r.y + 29);
        }
        ctx.restore();
      }
    }
    // The overlay reads hover and selection; keep those out of this effect's dependencies.
    untrack(drawOverlay);
  }

  const shades = new Map();
  function depthShade(base, d) {
    // Nested folders get slightly lighter so the hierarchy reads without heavy borders.
    const key = base + d;
    if (!shades.has(key)) {
      const m = /^#?([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})/i.exec(base) ?? [0, '2c', '2c', '2f'];
      const t = Math.min(d - 1, 5) * 0.03;
      const ch = (hex) => Math.round(parseInt(hex, 16) + (255 - parseInt(hex, 16)) * t);
      shades.set(key, `rgb(${ch(m[1])},${ch(m[2])},${ch(m[3])})`);
    }
    return shades.get(key);
  }

  // Hit-testing: the deepest rect under the point. Rects are emitted parent-first.
  function hit(x, y) {
    for (let i = rects.length - 1; i >= 0; i--) {
      const r = rects[i];
      if (x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h) return r;
    }
    return null;
  }

  const selectedRect = $derived(selected != null ? rects.find((q) => q.id === selected && q.kind !== K_REST) : null);

  function drawOverlay() {
    if (!overCanvas) return;
    const dpr = window.devicePixelRatio || 1;
    const ctx = overCanvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const accent = accentCache || (accentCache = css('--accent'));
    if (hoverRect) {
      const r = hoverRect;
      ctx.strokeStyle = 'rgba(255,255,255,0.9)';
      ctx.lineWidth = 1.5;
      ctx.strokeRect(r.x + 0.75, r.y + 0.75, r.w - 2.5, r.h - 2.5);
    }
    if (selectedRect) {
      const r = selectedRect;
      ctx.strokeStyle = accent;
      ctx.lineWidth = 2.5;
      ctx.strokeRect(r.x + 1.25, r.y + 1.25, r.w - 3.5, r.h - 3.5);
    }
  }

  $effect(() => {
    // Track only the hovered rect and selected rect — NOT pointer x/y pixels.
    void selectedRect;
    void hoverRect;
    drawOverlay();
  });

  function onmove(e) {
    const b = overCanvas.getBoundingClientRect();
    const x = e.clientX - b.left,
      y = e.clientY - b.top;
    const r = hit(x, y);
    if (r?.id !== hoverRect?.id || r?.kind !== hoverRect?.kind) {
      hoverRect = r;
      hover = r ? { r, x, y } : null;
      if (r) loadHover(r);
    } else if (r) hover = { r, x, y };
  }

  let hoverSeq = 0;
  async function loadHover(r) {
    const my = ++hoverSeq;
    const v = version;
    hoverPath = paths.get(r.id) ?? '';
    if (!names.has(r.id)) {
      const [n] = await api.nodes([r.id]).catch(() => []);
      if (v !== version) return;
      if (n) names.set(n.id, n);
      if (my === hoverSeq && hover?.r.id === r.id) hover = { ...hover };
    }
    if (!paths.has(r.id)) {
      const p = await api.pathOf(r.id).catch(() => '');
      if (v !== version) return;
      paths.set(r.id, p);
      if (my === hoverSeq && hover?.r.id === r.id) hoverPath = p;
    }
  }

  function at(e) {
    const b = overCanvas.getBoundingClientRect();
    return hit(e.clientX - b.left, e.clientY - b.top);
  }

  function onclick(e) {
    const r = at(e);
    if (r) onselect?.(r.id);
  }

  function oncontextmenu(e) {
    e.preventDefault();
    const r = at(e);
    if (r) onmenu?.(r.id, e.clientX, e.clientY);
  }

  function ondblclick(e) {
    const r = at(e);
    if (r && r.kind !== K_FILE) onzoom?.(r.id);
  }

  const hn = $derived(hover ? names.get(hover.r.id) : null);
  // "Small items" blocks carry their folder's id. Blocks share the area of the folder they are in
  // by size, so the size of this one follows from the blocks around it.
  const rest = $derived.by(() => {
    const r = hover?.r;
    if (r?.kind !== K_REST) return null;
    const inFocus = r.id === focus;
    const p = inFocus ? null : rects.find((q) => q.id === r.id && q.kind !== K_REST);
    const area = p ? (p.kind === K_DIR_HEADER ? (p.w - 2) * (p.h - 19) : (p.w - 2) * (p.h - 2)) : w * h;
    const alloc = inFocus ? focusAlloc : (hn?.alloc ?? 0);
    return { name: inFocus ? focusName : (hn?.name ?? ''), inFocus, bytes: area > 0 ? alloc * Math.min(1, (r.w * r.h) / area) : 0 };
  });
  const tipLeft = $derived(hover ? (hover.x + 300 > w ? hover.x - 296 : hover.x + 16) : 0);
  const tipTop = $derived(hover ? (hover.y + 120 > h ? hover.y - 108 : hover.y + 16) : 0);

  // Legend: the same totals as the Types & age tab, so the two always agree.
  let totals = $state.raw(null);
  let totalSeq = 0;
  $effect(() => {
    const f = focus;
    void version;
    const my = ++totalSeq;
    api.breakdown(f).then((b) => my === totalSeq && (totals = b), () => my === totalSeq && (totals = null));
  });
  const legend = $derived.by(() => {
    const age = lens === 'age';
    const sums = (age ? totals?.ages : totals?.cats) ?? [];
    const total = sums.reduce((s, v) => s + v, 0) || 1;
    // How much of the map each colour covers, so every colour big enough to notice gets a name.
    const seen = w * h * 0.002;
    const area = { dir: 0, rest: 0 };
    for (const r of rects) {
      if (r.kind === K_DIR_HEADER || r.kind === K_DIR_INSET) continue;
      const key = r.kind === K_REST ? 'rest' : age ? (r.age === 255 ? AGE.length : r.age) : CAT[r.cat] ? r.cat : 'dir';
      area[key] = (area[key] ?? 0) + r.w * r.h;
    }
    const out = sums
      .map((v, i) => ({ key: i, v, share: (v / total) * 100, ...(age ? AGE[i] ?? { name: 'Unknown', color: AGE_UNKNOWN } : CAT[i]) }))
      .filter((it) => it.share >= 0.5 || area[it.key] > seen);
    if (!age) out.sort((a, b) => b.v - a.v);
    if (area.dir > seen) out.push({ key: 'dir', name: 'Folders (zoom to see inside)', color: FOLDER });
    if (area.rest > seen) out.push({ key: 'rest', name: 'Many small items', color: SMALL });
    return out;
  });
</script>

<div class="tm">
  <div class="stage" bind:this={wrap}>
    <!-- The folder list is the keyboard and screen-reader route to the same items. -->
    <canvas aria-hidden="true" bind:this={mapCanvas} style="width:{w}px;height:{h}px"></canvas>
    <canvas
      class="over"
      bind:this={overCanvas}
      style="width:{w}px;height:{h}px"
      onmousemove={onmove}
      onmouseleave={() => ((hover = null), (hoverRect = null))}
      {onclick}
      {ondblclick}
      {oncontextmenu}
      aria-hidden="true"
    ></canvas>
    {#if loading && !rects.length}<div class="loading muted">Laying out…</div>{/if}
    {#if !loading && !rects.length && w}<div class="loading muted">This folder is empty</div>{/if}
    {#if hover && rest?.name}
      <div class="tip" style="left:{tipLeft}px;top:{tipTop}px">
        <b>Small items in {rest.name}</b>
        <div class="tip-row"><span class="num">About {bytes(rest.bytes)}</span><span class="muted">{pct(rest.bytes, focusAlloc).toFixed(1)}% of view</span></div>
        <div class="muted">Too small to draw one by one. {rest.inFocus ? 'The Folders tab lists them.' : `Double-click to open ${rest.name}.`}</div>
      </div>
    {:else if hover && hn && hover.r.kind !== K_REST}
      <div class="tip" style="left:{tipLeft}px;top:{tipTop}px">
        <b>{hn.name}</b>
        <div class="tip-row"><span class="num">{bytes(hn.alloc)}</span><span class="muted">{pct(hn.alloc, focusAlloc).toFixed(1)}% of view</span></div>
        {#if hn.dir}<div class="muted">{countsKnown() ? `${plural(hn.files, 'file')} · changed` : 'Changed'} {date(hn.mtime)}</div>{:else}<div class="muted">Modified {date(hn.mtime)}</div>{/if}
        {#if hoverPath}<div class="tip-path num">{hoverPath}</div>{/if}
      </div>
    {/if}
  </div>
  <div class="legend">
    {#each legend as l (l.key)}
      <span class="lg"><i style="background:{l.color}"></i>{l.name}{#if l.share != null}<span class="muted num">{l.share.toFixed(1)}%</span>{/if}</span>
    {/each}
  </div>
</div>

<style>
  .tm {
    display: grid;
    grid-template-rows: 1fr auto;
    height: 100%;
    min-height: 0;
  }
  .stage {
    position: relative;
    min-height: 0;
    overflow: hidden;
    border-radius: 6px;
  }
  canvas {
    position: absolute;
    inset: 0;
    display: block;
  }
  .over {
    cursor: pointer;
  }
  .loading {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    pointer-events: none;
  }
  .tip {
    position: absolute;
    width: 280px;
    padding: 10px 12px;
    border-radius: 6px;
    background: var(--raised);
    box-shadow: var(--shadow);
    pointer-events: none;
    display: grid;
    gap: 3px;
    font-size: 12px;
    z-index: 5;
  }
  .tip b {
    font-size: 13px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tip-row {
    display: flex;
    justify-content: space-between;
  }
  .tip-path {
    font-size: 11px;
    color: var(--text3);
    word-break: break-all;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 16px;
    padding: 10px 2px 2px;
    font-size: 12px;
    color: var(--text2);
    min-height: 30px;
  }
  .lg {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .lg i {
    width: 10px;
    height: 10px;
    border-radius: 2px;
  }
</style>
