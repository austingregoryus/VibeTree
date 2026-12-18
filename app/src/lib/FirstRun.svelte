<script>
  // Shown once, before the first scan: what VibeTree can do to files and who is responsible.
  import { modal } from './a11y.js';

  const KEY = 'vibetree.responsibility.v1';
  let seen = $state(readSeen());
  let agreed = $state(false);

  function readSeen() {
    try {
      return localStorage.getItem(KEY) === 'yes';
    } catch {
      return false;
    }
  }
  function accept() {
    try {
      localStorage.setItem(KEY, 'yes');
    } catch {
      // Storage unavailable: ask again next time.
    }
    seen = true;
  }
</script>

{#if !seen}
  <div class="scrim">
    <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="fr-title" use:modal={{ onclose: () => {}, canClose: () => false }}>
      <h2 id="fr-title">Before you start</h2>
      <p>
        VibeTree can move files to the Recycle Bin, delete caches and build folders, run uninstallers, remove registry entries, merge files into hard links and compress
        folders. Some of these can't be undone.
      </p>
      <ul>
        <li>Read every confirmation and check each item in it before you approve it. Nothing happens until you do.</li>
        <li>You decide what is removed or changed, and you are responsible for the result, including any data that is lost.</li>
        <li>VibeTree is provided as is, without warranty of any kind (see the MIT license). Its authors aren't liable for lost data or other damage.</li>
        <li>Keep backups of anything you can't replace.</li>
      </ul>
      <label class="agree">
        <input type="checkbox" bind:checked={agreed} />
        <span>I understand, and I'm responsible for what I remove with VibeTree.</span>
      </label>
      <div class="acts">
        <button class="btn primary" disabled={!agreed} data-autofocus onclick={accept}>Continue</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .scrim {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.55);
    display: grid;
    place-items: center;
    z-index: 100;
  }
  .dialog {
    width: min(560px, calc(100% - 32px));
    max-height: calc(100% - 64px);
    overflow: auto;
    padding: 24px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
    display: grid;
    gap: 14px;
  }
  h2 {
    margin: 0;
    font: 600 20px var(--display);
  }
  p,
  ul {
    margin: 0;
    color: var(--text2);
    line-height: 1.5;
  }
  ul {
    padding-left: 20px;
    display: grid;
    gap: 6px;
  }
  .agree {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 10px 12px;
    border-radius: 6px;
    background: var(--layer2);
    cursor: pointer;
  }
  .agree input {
    margin-top: 3px;
    accent-color: var(--accent);
  }
  .acts {
    display: flex;
    justify-content: flex-end;
  }
</style>
