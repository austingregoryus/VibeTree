// App-wide state shared by the shell and the views.

import { api } from './api.js';
import { modalOpen } from './a11y.js';

export const app = $state({
  view: 'disk', // disk | cleanup | apps | perf
  env: null, // { elevated, volumes }
  summary: null, // { root, meta, nodes } of the loaded scan
  scanning: null, // { target, fast, progress } while a scan runs
  scanError: '',
  /** Bumped only when a genuinely new tree is loaded (scan or snapshot), not on a refresh after a delete. */
  treeId: 0,
  /** Bumped whenever the scanned tree changes (recycle, cleanup), so views refetch. */
  version: 0,
  /** Bumped when an uninstall finishes so Leftovers / BrokenEntries refresh without wiping Disk/Cleanup. */
  appsVersion: 0,
  /** Folder the Disk view is focused on. */
  focus: 0,
  /** Selected node id in the Disk view. */
  selected: null,
  /** Disk items staged for the Recycle Bin: id → { id, name, alloc, path }. */
  staged: {},
  /** Totals staged in the other views, for the Reclaim tray. */
  cleanupStaged: { count: 0, bytes: 0 },
  appsStaged: { count: 0, bytes: 0 },
  toast: null, // { text, kind, action?: { label, onclick } }
});

let toastTimer;
export function toast(text, kind = 'info', ms = 4200, action = null) {
  app.toast = { text, kind, action };
  clearTimeout(toastTimer);
  const dur = action ? Math.max(ms, 7000) : ms;
  toastTimer = setTimeout(() => (app.toast = null), dur);
}

/** Refresh `app.summary` and repair `app.focus` if a deletion removed it. */
export async function refreshTreeAfterDelete() {
  try {
    const s = await api.current();
    if (s) app.summary = s;
  } catch {
    // keep previous summary if unavailable
  }
  if (app.focus !== 0) {
    try {
      await api.node(app.focus);
    } catch {
      // Focus was deleted; walk up to the root so TreeTable/Treemap never stall.
      app.focus = 0;
    }
  }
  app.version++;
}

/** Make `summary` the current tree. Ids belong to one tree, so everything keyed by them resets. */
export function setTree(summary) {
  app.summary = summary;
  app.treeId++;
  app.focus = 0;
  app.selected = null;
  app.staged = {};
  app.version++;
}

export async function startScan(target, fast) {
  // The backend refuses a second scan; don't send one.
  if (app.scanning) return;
  app.scanError = '';
  app.scanning = { target, fast, progress: null };
  try {
    const s = await api.scan(target, fast, (p) => {
      if (app.scanning) app.scanning.progress = p;
    });
    setTree(s);
    // A dialog that is open (an uninstall, a cleanup review) stays in front; the view is
    // switched only when nothing is in the way.
    if (modalOpen()) toast('Scan finished. Open Disk to see it.');
    else app.view = 'disk';
  } catch (e) {
    app.scanError = typeof e === 'string' ? e : e?.message ?? String(e);
  } finally {
    app.scanning = null;
  }
}

export function stagedList() {
  return Object.values(app.staged);
}

// Windows paths compare without case; a trailing slash never matters.
export const normPath = (p) => p.replace(/[\\/]+/g, '\\').replace(/\\$/, '').toLowerCase();

/**
 * Stage or unstage an item. An item inside a staged folder is not staged again (it would count
 * twice), and staging a folder drops the staged items inside it. Returns 'staged', 'unstaged'
 * or 'covered'. `quiet` skips the toast, for bulk staging.
 */
export function toggleStage(n, path, quiet = false) {
  if (app.staged[n.id]) {
    delete app.staged[n.id];
    return 'unstaged';
  }
  const me = normPath(path ?? '');
  if (me) {
    const cover = Object.values(app.staged).find((s) => s.dir && s.path && me.startsWith(normPath(s.path) + '\\'));
    if (cover) {
      if (!quiet) toast(`Already included in ${cover.name}, which is staged.`);
      return 'covered';
    }
    if (n.dir) {
      const inside = Object.values(app.staged).filter((s) => s.path && normPath(s.path).startsWith(me + '\\'));
      for (const s of inside) delete app.staged[s.id];
      if (inside.length && !quiet) toast(`${n.name} replaces ${inside.length} staged ${inside.length === 1 ? 'item' : 'items'} inside it.`);
    }
  }
  app.staged[n.id] = { id: n.id, name: n.name, alloc: n.alloc, dir: n.dir, path };
  return 'staged';
}
