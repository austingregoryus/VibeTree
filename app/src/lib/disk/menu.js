// Opening the right-click menu from a list whose rows carry their node id in data-id.

/** True for the Menu key and Shift+F10. */
export const isMenuKey = (e) => e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10');

/**
 * Handler for `contextmenu` on such a list. A pointer opens the menu of the row under it. The
 * keyboard sends the same event from whatever has focus, and gets the menu of the selected row.
 */
export function onRowMenu(e, bySelection, open) {
  e.preventDefault();
  if (e.button !== 2 && e.pointerType !== 'touch' && e.pointerType !== 'pen') return bySelection();
  const row = e.target.closest?.('[data-id]');
  if (row) open(Number(row.dataset.id), e.clientX, e.clientY);
}

/** Open the menu of `id` just under its row. */
export function openAtRow(row, id, open) {
  if (!row || id == null) return;
  const r = row.getBoundingClientRect();
  open(id, r.left + 32, r.bottom);
}
