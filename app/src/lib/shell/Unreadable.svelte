<script>
  // The status bar's "folders unreadable" note, and what it means.
  import Icon from '../Icon.svelte';
  import { count, plural } from '../api.js';
  import { app, startScan } from '../state.svelte.js';
  import { modal } from '../a11y.js';

  let open = $state(false);
  let left = $state(0);

  const meta = $derived(app.summary.meta);
  const n = $derived(meta.denied);
  // Same rule as the drive picker: only the file table of a local NTFS drive can be read.
  const drive = $derived(/^[A-Za-z]:\\?$/.test(meta.root_path) && app.env?.volumes?.find((v) => v.root.slice(0, 2).toLowerCase() === meta.root_path.slice(0, 2).toLowerCase()));
  const canFast = $derived(!!drive && drive.fs === 'NTFS' && drive.kind !== 'network' && meta.mode !== 'mft' && !app.env.elevated);

  function toggle(e) {
    left = Math.max(8, Math.min(e.currentTarget.getBoundingClientRect().left, window.innerWidth - 348));
    open = !open;
  }
  function fast() {
    open = false;
    app.view = 'disk';
    startScan(meta.root_path, true);
  }
</script>

<button class="note" onclick={toggle} aria-haspopup="dialog" aria-expanded={open}>{count(n)} {n === 1 ? 'folder' : 'folders'} unreadable</button>
{#if open}
  <div class="pop" style="left:{left}px" role="dialog" aria-modal="true" aria-labelledby="unread-title" use:modal={{ onclose: () => (open = false), outside: true }}>
    <b id="unread-title">{plural(n, 'folder')} couldn't be read</b>
    <p>Windows didn't let VibeTree open {n === 1 ? 'this folder' : 'these folders'}, so anything inside is missing from the sizes. {n === 1 ? 'It usually belongs' : 'They usually belong'} to Windows or to another account on this PC.</p>
    {#if canFast}
      <p>A fast scan reads the drive's file table instead, so it sees them too. Windows asks for administrator approval once.</p>
    {/if}
    <div class="acts">
      <button class="btn small" data-autofocus onclick={() => (open = false)}>Close</button>
      {#if canFast}<button class="btn small primary" onclick={fast}><Icon name="bolt" size={13} />Fast scan</button>{/if}
    </div>
  </div>
{/if}

<style>
  .note {
    height: 20px;
    padding: 0 4px;
    margin: 0 -4px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--warn);
    text-decoration: underline dotted;
    text-underline-offset: 3px;
  }
  .note:hover {
    background: var(--hover);
  }
  .note:focus-visible {
    outline-offset: -1px;
  }
  /* Fixed, because the status bar clips what sticks out of it. */
  .pop {
    position: fixed;
    bottom: 40px;
    width: 340px;
    padding: 14px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    color: var(--text);
    white-space: normal;
    z-index: 60;
    display: grid;
    gap: 8px;
  }
  p {
    margin: 0;
    color: var(--text2);
  }
  .acts {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 4px;
  }
</style>
