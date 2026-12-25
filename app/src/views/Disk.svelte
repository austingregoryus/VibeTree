<script>
  import { app } from '../lib/state.svelte.js';
  import Picker from '../lib/disk/Picker.svelte';
  import Scanning from '../lib/disk/Scanning.svelte';
  import Explorer from '../lib/disk/Explorer.svelte';

  let picking = $state(false);
  const exploring = $derived(!!app.summary && !app.scanning && !picking);
  $effect(() => {
    if (app.scanning) picking = false;
  });
</script>

{#if app.scanning}
  <Scanning />
{:else if !app.summary || picking}
  <Picker onclose={app.summary ? () => (picking = false) : null} />
{/if}
{#if app.summary}
  <!-- Hidden rather than removed, so "Back" and a cancelled scan return to the same tab and folder. -->
  <div class="keep" hidden={!exploring}><Explorer shown={exploring} onnewscan={() => (picking = true)} /></div>
{/if}

<style>
  .keep {
    height: 100%;
  }
</style>
