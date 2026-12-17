<script>
  import { app } from '../lib/state.svelte.js';
  import Picker from '../lib/disk/Picker.svelte';
  import Scanning from '../lib/disk/Scanning.svelte';
  import Explorer from '../lib/disk/Explorer.svelte';

  let picking = $state(false);
  $effect(() => {
    if (app.scanning) picking = false;
  });
</script>

{#if app.scanning}
  <Scanning />
{:else if !app.summary || picking}
  <Picker onclose={app.summary ? () => (picking = false) : null} />
{:else}
  <Explorer onnewscan={() => (picking = true)} />
{/if}
