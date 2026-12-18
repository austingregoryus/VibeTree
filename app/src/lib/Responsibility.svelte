<script>
  // The reminder shown in every confirmation that removes or changes something.
  import Icon from './Icon.svelte';
</script>

<p class="resp">
  <Icon name="warn" size={14} />
  <span>
    Check every item before you continue. You decide what is removed or changed, and you are responsible for it. VibeTree comes with no warranty and can't promise to
    get lost data back. Keep backups of anything you can't replace.
  </span>
</p>

<style>
  .resp {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    margin: 0;
    padding: 10px 12px;
    border-radius: 6px;
    background: rgba(227, 163, 63, 0.1);
    color: var(--text2);
    font-size: 12px;
    line-height: 1.45;
    text-align: left;
  }
  .resp :global(svg) {
    flex: none;
    margin-top: 1px;
    color: var(--warn);
  }
</style>
