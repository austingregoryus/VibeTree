// Small keyboard and focus helpers shared by the dialogs, popovers and list views.

const TABBABLE = 'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
const EDITABLE = 'input, select, textarea, button, [contenteditable]:not([contenteditable="false"])';

let open = 0;

/** True while any dialog made with `modal` is open. For global key handlers. */
export const modalOpen = () => open > 0;

/** True when the event came from a form control, where letters and Backspace belong to the control. */
export const inFormControl = (e) => e.target instanceof Element && !!e.target.closest(EDITABLE);

/** Remember the focused element; the returned function puts focus back on it. */
export function saveFocus() {
  const el = document.activeElement;
  return () => {
    if (el instanceof HTMLElement && el.isConnected && !el.closest('[inert]')) el.focus({ preventScroll: true });
  };
}

function tabbables(node) {
  return [...node.querySelectorAll(TABBABLE)].filter((el) => !el.closest('[inert]') && el.getClientRects().length > 0);
}

/**
 * Svelte action for dialogs and popovers.
 *   use:modal={{ onclose, canClose, outside }}
 * Moves focus in (an element marked data-autofocus wins, else the first control), traps Tab,
 * closes on Escape when `canClose()` allows it, makes everything else on the page inert, and
 * restores focus on destroy. `outside: true` also closes on a press outside (popovers). The
 * toast stays usable: Tab reaches its buttons last, and a press on it is not a press outside.
 */
export function modal(node, initial = {}) {
  let opts = initial;
  const restore = saveFocus();
  const changed = [];
  open++;

  // Everything that is not this node or one of its ancestors goes inert, so it is neither
  // tabbable nor clickable. data-inert-skip keeps an element live: a live region (the toast)
  // or the window's own buttons. Something that holds one goes inert piece by piece instead.
  const makeInert = (el) => {
    if (el.inert || el.hasAttribute('data-inert-skip') || el.tagName === 'SCRIPT') return;
    if (el.querySelector('[data-inert-skip]')) {
      for (const c of el.children) makeInert(c);
      return;
    }
    el.inert = true;
    changed.push(el);
  };
  for (let el = node; el && el !== document.documentElement; el = el.parentElement) {
    for (const sib of el.parentElement?.children ?? []) {
      if (sib !== el) makeInert(sib);
    }
  }

  if (!node.hasAttribute('tabindex')) node.tabIndex = -1;
  const focusFirst = () => {
    const first = node.querySelector('[data-autofocus]:not([disabled])') ?? tabbables(node)[0] ?? node;
    first.focus({ preventScroll: true });
  };
  focusFirst();

  function onkeydown(e) {
    if (e.key === 'Escape') {
      if (!e.defaultPrevented && opts.onclose && (opts.canClose?.() ?? true)) {
        e.preventDefault();
        e.stopPropagation();
        opts.onclose();
      }
    } else if (e.key === 'Tab') {
      const list = tabbables(node);
      const notice = document.querySelector('[data-toast]');
      const beyond = notice ? tabbables(notice) : [];
      if (!list.length) return (e.preventDefault(), beyond[0]?.focus());
      const first = list[0];
      const last = list[list.length - 1];
      const a = document.activeElement;
      // Focus can start on something that isn't a tab stop, such as the heading above them.
      const atTop = a === first || !!(first.compareDocumentPosition(a) & Node.DOCUMENT_POSITION_PRECEDING);
      if (e.shiftKey && atTop) (e.preventDefault(), (beyond[beyond.length - 1] ?? last).focus());
      else if (!e.shiftKey && a === last) (e.preventDefault(), (beyond[0] ?? first).focus());
      else if (!node.contains(a)) (e.preventDefault(), first.focus());
    }
  }
  node.addEventListener('keydown', onkeydown);

  // The dialog swaps its content (review → running → done) and buttons get disabled; when
  // that strands focus, bring it back inside.
  const watch = new MutationObserver(() => {
    const a = document.activeElement;
    if (a === node || !node.contains(a) || a.disabled) focusFirst();
  });
  watch.observe(node, { childList: true, subtree: true, attributes: true, attributeFilter: ['disabled'] });

  // Inert elements are not hit-test targets, so a click on one lands on something else.
  // Listening for click, not pointerdown, keeps the trigger from reopening what this closes.
  const onpress = (e) => {
    if (opts.outside && !node.contains(e.target) && !e.target.closest?.('[data-toast]') && (opts.canClose?.() ?? true)) opts.onclose?.();
  };
  document.addEventListener('click', onpress, true);

  return {
    update(next) {
      opts = next ?? {};
    },
    destroy() {
      open--;
      watch.disconnect();
      node.removeEventListener('keydown', onkeydown);
      document.removeEventListener('click', onpress, true);
      for (const el of changed) el.inert = false;
      restore();
    },
  };
}

/**
 * Roving-tabindex navigation for a list of rows (`role="row"` children of one container).
 * Arrow keys, Home and End move focus between rows. Returns true when it handled the key.
 * Only acts on keys pressed on the row itself, so controls inside a row keep their keys.
 */
export function rowNav(e, onmove) {
  const row = e.currentTarget;
  if (e.target !== row) return false;
  const rows = [...row.parentElement.children].filter((el) => el.getAttribute('role') === 'row' && el.hasAttribute('data-row'));
  const i = rows.indexOf(row);
  let j;
  if (e.key === 'ArrowDown') j = i + 1;
  else if (e.key === 'ArrowUp') j = i - 1;
  else if (e.key === 'Home') j = 0;
  else if (e.key === 'End') j = rows.length - 1;
  else return false;
  e.preventDefault();
  const to = rows[Math.max(0, Math.min(rows.length - 1, j))];
  if (to && to !== row) {
    to.focus();
    to.scrollIntoView({ block: 'nearest' });
    onmove?.(to.getAttribute('data-row'));
  }
  return true;
}

/**
 * Key handler for a selectable row: arrows move (and `move(id)` follows, so the inspector
 * tracks focus), Space toggles the checkbox, Enter opens the inspector. Rows carry their id in
 * data-row.
 */
export function rowKeys(e, { toggle, open, move }) {
  if (rowNav(e, move)) return;
  if (e.target !== e.currentTarget) return;
  if (e.key === ' ') (e.preventDefault(), toggle());
  else if (e.key === 'Enter') (e.preventDefault(), open?.());
}
