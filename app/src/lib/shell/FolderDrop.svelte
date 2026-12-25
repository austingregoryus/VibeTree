<script>
  // Drop a folder or a drive on the window to scan it.
  import { onMount } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import Icon from '../Icon.svelte';
  import { inTauri } from '../api.js';
  import { app, startScan, toast } from '../state.svelte.js';
  import { modalOpen } from '../a11y.js';

  let over = $state(false);

  function drop(paths) {
    if (modalOpen() || !paths?.length) return;
    if (app.scanning) return toast('A scan is already running.', 'warn');
    if (paths.length > 1) return toast('Drop one folder at a time.', 'warn');
    startScan(paths[0], false, { dropped: true });
  }

  onMount(() => {
    if (!inTauri) return;
    let off = null;
    let gone = false;
    getCurrentWindow()
      .onDragDropEvent(({ payload: p }) => {
        if (p.type === 'enter') over = !modalOpen() && !app.scanning && p.paths?.length === 1;
        else if (p.type !== 'over') over = false;
        if (p.type === 'drop') drop(p.paths);
      })
      .then((f) => (gone ? f() : (off = f)), () => {});
    return () => {
      gone = true;
      off?.();
    };
  });
</script>

{#if over}
  <div class="drop" aria-hidden="true"><span><Icon name="folder" size={20} />Drop a folder to scan it</span></div>
{/if}

<style>
  .drop {
    position: fixed;
    inset: 48px 0 28px 64px;
    display: grid;
    place-items: center;
    border: 2px dashed var(--accent);
    border-radius: 8px;
    background: color-mix(in srgb, var(--mica) 80%, transparent);
    pointer-events: none;
    z-index: 90;
  }
  span {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 14px 20px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    font: 600 16px/22px var(--display);
  }
</style>
