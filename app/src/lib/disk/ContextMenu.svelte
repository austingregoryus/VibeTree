<script>
  // A menu at a point on the screen. Arrow keys, Home, End and first letters move; Enter or Space
  // chooses; Escape, Tab, or a press anywhere else closes. Focus goes back to where it was.
  // items: [{ label, icon, run, why? } | null]. `why` turns an item off and says the reason; null is a line.
  import { onMount } from 'svelte';
  import Icon from '../Icon.svelte';
  import { saveFocus } from '../a11y.js';

  let { x, y, label, items, onclose } = $props();

  let el;
  let restore = () => {};
  let closed = false;

  function close(back = true) {
    if (closed) return;
    closed = true;
    if (back) restore();
    onclose();
  }

  const entries = () => [...el.querySelectorAll('[role="menuitem"]')];

  onMount(() => {
    restore = saveFocus();
    // Beside the pointer, or on its other side when there is no room.
    const { offsetWidth: w, offsetHeight: h } = el;
    const edge = 8;
    el.style.left = `${Math.max(edge, x + w + edge > innerWidth ? Math.min(x, innerWidth - edge) - w : x)}px`;
    el.style.top = `${Math.max(edge, y + h + edge > innerHeight ? Math.min(y, innerHeight - edge) - h : y)}px`;
    entries()[0]?.focus({ preventScroll: true });
  });

  function choose(it) {
    if (it.why) return;
    close();
    it.run();
  }

  function onkeydown(e) {
    const list = entries();
    const i = list.indexOf(document.activeElement);
    let to = -1;
    if (e.key === 'ArrowDown') to = (i + 1) % list.length;
    else if (e.key === 'ArrowUp') to = i <= 0 ? list.length - 1 : i - 1;
    else if (e.key === 'Home') to = 0;
    else if (e.key === 'End') to = list.length - 1;
    else if (e.key === 'Escape' || e.key === 'Tab') close();
    else if (e.key.length === 1 && e.key !== ' ' && !e.ctrlKey && !e.altKey && !e.metaKey) {
      const k = e.key.toLowerCase();
      const n = list.length;
      to = [...list.keys()].map((d) => (i + 1 + d) % n).find((j) => list[j].textContent.trim().toLowerCase().startsWith(k)) ?? -1;
    } else return;
    e.preventDefault();
    e.stopPropagation();
    if (to >= 0) list[to].focus();
  }
</script>

<svelte:window
  onpointerdowncapture={(e) => !el.contains(e.target) && close()}
  onwheelcapture={(e) => !el.contains(e.target) && close()}
  onresize={() => close()}
/>

<div
  class="menu"
  role="menu"
  aria-label={label}
  tabindex="-1"
  bind:this={el}
  {onkeydown}
  onfocusout={(e) => !el.contains(e.relatedTarget) && close(false)}
  oncontextmenu={(e) => e.preventDefault()}
>
  {#each items as it, i (i)}
    {#if it}
      <button role="menuitem" tabindex="-1" aria-disabled={it.why ? 'true' : undefined} onclick={() => choose(it)} onpointerenter={(e) => e.currentTarget.focus({ preventScroll: true })}>
        <Icon name={it.icon} size={14} />
        <span>{it.label}{#if it.why}<small>{it.why}</small>{/if}</span>
      </button>
    {:else}
      <hr />
    {/if}
  {/each}
</div>

<style>
  .menu {
    position: fixed;
    left: 0;
    top: 0;
    z-index: 60;
    width: max-content;
    min-width: 200px;
    max-width: min(300px, calc(100vw - 16px));
    max-height: calc(100vh - 16px);
    overflow: auto;
    padding: 4px;
    border-radius: 8px;
    background: var(--raised);
    box-shadow: var(--shadow);
  }
  button {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    width: 100%;
    padding: 6px 10px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    text-align: left;
  }
  button > :global(svg) {
    margin-top: 2px;
    color: var(--text2);
  }
  button:focus {
    background: var(--sel);
    outline: none;
  }
  button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  button[aria-disabled] {
    color: var(--text3);
  }
  small {
    display: block;
    font-size: 11px;
    line-height: 15px;
    color: var(--text2);
  }
  hr {
    margin: 4px 0;
    border: 0;
    border-top: 1px solid var(--stroke);
  }
</style>
