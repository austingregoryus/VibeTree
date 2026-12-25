<script>
  // One short message at a time, over the status bar so it never covers the buttons at the
  // bottom of a view or a dialog. Its clock stops while the pointer or the keyboard is on it.
  import Icon from '../Icon.svelte';
  import { app, dismissToast, holdToast } from '../state.svelte.js';

  let box = $state();
  let back = null; // what had focus before the toast did

  function onfocusin(e) {
    if (!box.contains(e.relatedTarget)) back = e.relatedTarget;
    holdToast('focus', true);
  }
  function onfocusout(e) {
    if (!box?.contains(e.relatedTarget)) holdToast('focus', false);
  }
  function close() {
    const focused = box.contains(document.activeElement);
    dismissToast();
    if (focused && back?.isConnected) back.focus({ preventScroll: true });
  }
  function act() {
    const { onclick } = app.toast.action;
    close(); // first, so a toast from the action itself stays
    onclick?.();
  }
  function onkeydown(e) {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    close();
  }
</script>

{#if app.toast}
  <!-- svelte-ignore a11y_no_static_element_interactions (only pauses the clock; the buttons act) -->
  <div class="toast {app.toast.kind}" data-toast data-inert-skip bind:this={box} onpointerenter={() => holdToast('hover', true)} onpointerleave={() => holdToast('hover', false)} {onfocusin} {onfocusout} {onkeydown}>
    <span class="text" role="status" title={app.toast.text}>{app.toast.text}</span>
    {#if app.toast.action}
      <button class="act" onclick={act}>{app.toast.action.label}</button>
    {/if}
    <button class="x" aria-label="Dismiss" title="Dismiss" onclick={close}><Icon name="close" size={12} /></button>
  </div>
{/if}

<style>
  .toast {
    position: fixed;
    bottom: 2px;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 12px;
    width: max-content;
    max-width: min(760px, calc(100vw - 24px));
    min-height: 36px;
    padding: 4px 6px 4px 14px;
    border-radius: 6px;
    background: var(--raised);
    box-shadow: var(--shadow);
    z-index: 110;
    border-left: 3px solid var(--accent);
    animation: rise 0.18s ease-out;
  }
  /* Two lines at most: a third would reach the action bars. The rest is in the title. */
  .text {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  .act {
    border: 0;
    background: transparent;
    color: var(--accent);
    font-weight: 600;
    padding: 0;
    white-space: nowrap;
  }
  .act:hover {
    text-decoration: underline;
  }
  .x {
    flex: none;
    width: 24px;
    height: 24px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    color: var(--text3);
    display: grid;
    place-items: center;
  }
  .x:hover {
    background: var(--hover);
    color: var(--text);
  }
  .toast.good {
    border-left-color: var(--good);
  }
  .toast.warn {
    border-left-color: var(--warn);
  }
  .toast.bad {
    border-left-color: var(--bad);
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translate(-50%, 6px);
    }
  }
</style>
