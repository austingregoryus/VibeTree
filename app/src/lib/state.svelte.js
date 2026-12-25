// App-wide state shared by the shell and the views.

import { api, errText } from './api.js';
import { modalOpen } from './a11y.js';

const VIEW_KEY = 'vibetree.view.v1';
const VIEWS = ['disk', 'cleanup', 'apps', 'perf'];

function savedView() {
  try {
    const v = localStorage.getItem(VIEW_KEY);
    return VIEWS.includes(v) ? v : 'disk';
  } catch {
    return 'disk';
  }
}

/** The app opens on the view it was closed on. */
export function rememberView(view) {
  try {
    localStorage.setItem(VIEW_KEY, view);
  } catch {
    // Storage unavailable: start on Disk next time.
  }
}

export const app = $state({
  view: savedView(), // disk | cleanup | apps | perf
  env: null, // { elevated, volumes }
  summary: null, // { root, meta, nodes, saved } of the loaded scan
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
  appsSection: 'apps', // which part of the Apps view is showing: apps | leftovers | broken
  toast: null, // { text, kind, action?: { label, onclick } }
});

let toastTimer;
let toastLeft = 0; // ms still to show once the pointer and focus are off it
let toastSince = 0;
const toastHeld = { hover: false, focus: false };

function runToast() {
  clearTimeout(toastTimer);
  if (toastHeld.hover || toastHeld.focus) return;
  toastSince = Date.now();
  toastTimer = setTimeout(dismissToast, toastLeft);
}

export function toast(text, kind = 'info', ms = 4200, action = null) {
  app.toast = { text, kind, action };
  toastLeft = action ? Math.max(ms, 7000) : ms;
  runToast();
}

export function dismissToast() {
  clearTimeout(toastTimer);
  toastHeld.hover = toastHeld.focus = false;
  app.toast = null;
}

/** Stop the toast's clock while the pointer (`hover`) or the keyboard (`focus`) is on it. */
export function holdToast(by, on) {
  if (!app.toast || toastHeld[by] === on) return;
  const running = !toastHeld.hover && !toastHeld.focus;
  toastHeld[by] = on;
  if (on && running) toastLeft = Math.max(1500, toastLeft - (Date.now() - toastSince));
  runToast();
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

const sameRoot = (a, b) => normPath(a.meta.root_path) === normPath(b.meta.root_path);

/**
 * Make `summary` the current tree. Ids belong to one tree, so everything keyed by them resets.
 * Staged items come back by path when the same place was scanned again.
 */
export function setTree(summary) {
  const again = app.summary && !app.summary.saved && !summary.saved && sameRoot(app.summary, summary);
  const staged = again ? stagedList() : [];
  app.summary = summary;
  app.treeId++;
  app.focus = 0;
  app.selected = null;
  app.staged = {};
  app.version++;
  if (staged.length) carryStaged(staged, app.treeId);
}

/** Stage `items` from the previous scan again, under their ids in tree `treeId`. */
async function carryStaged(items, treeId) {
  const ids = await Promise.all(items.map((s) => api.findPath(s.path).catch(() => null)));
  const nodes = await api.nodes(ids.filter((id) => id != null)).catch(() => []);
  if (app.treeId !== treeId) return;
  const byId = new Map(nodes.map((n) => [n.id, n]));
  let lost = 0;
  items.forEach((s, i) => {
    const n = byId.get(ids[i]);
    if (n && app.staged[n.id]) return; // staged again by hand meanwhile
    // An item staged at 0 bytes is one name of a hard link, which frees nothing.
    const res = n && toggleStage({ ...n, alloc: s.alloc ? n.alloc : 0 }, s.path, true);
    if (res !== 'staged' && res !== 'covered') lost++;
  });
  if (lost) toast(`Scan finished. ${lost} staged ${lost === 1 ? "item wasn't" : "items weren't"} found again, so ${lost === 1 ? 'it was' : 'they were'} unstaged.`, 'warn', 7000);
}

let starting = false; // a dropped path is being checked

/** `dropped`: `target` came from a drag and may be a file, which changes nothing. */
export async function startScan(target, fast, { dropped = false } = {}) {
  // The backend refuses a second scan; don't send one.
  if (app.scanning || starting) return;
  let progress = null;
  try {
    const run = api.scan(target, fast, (p) => {
      progress = p;
      if (app.scanning) app.scanning.progress = p;
    });
    if (dropped) {
      starting = true;
      const file = await refusedAsFile(run);
      starting = false;
      if (file) return toast('Only folders and drives can be scanned.', 'warn');
      app.view = 'disk';
    }
    app.scanError = '';
    app.scanning = { target, fast, progress };
    setTree(await run);
    // A dialog that is open (an uninstall, a cleanup review) stays in front; the view is
    // switched only when nothing is in the way.
    if (modalOpen()) toast('Scan finished. Open Disk to see it.');
    else app.view = 'disk';
  } catch (e) {
    app.scanError = errText(e);
  } finally {
    app.scanning = null;
  }
}

/** Waits briefly for the scan to turn down a path that isn't a folder, which it does at once. */
function refusedAsFile(run) {
  const answer = run.then(
    () => false,
    (e) => /is not a folder$/.test(errText(e)),
  );
  return Promise.race([answer, new Promise((r) => setTimeout(() => r(false), 400))]);
}

export function stagedList() {
  return Object.values(app.staged);
}

// Windows paths compare without case; a trailing slash never matters.
export const normPath = (p) => p.replace(/[\\/]+/g, '\\').replace(/\\$/, '').toLowerCase();

/**
 * Stage or unstage an item. An item inside a staged folder is not staged again (it would count
 * twice), and staging a folder drops the staged items inside it. Items Windows or its programs
 * need are refused ('kept'), and so is everything in an earlier scan ('saved'). Returns 'staged',
 * 'unstaged', 'covered', 'kept' or 'saved'. `quiet` skips the toast, for bulk staging.
 */
export function toggleStage(n, path, quiet = false) {
  if (app.staged[n.id]) {
    delete app.staged[n.id];
    return 'unstaged';
  }
  if (app.summary?.saved) {
    if (!quiet) toast('This is an earlier scan. Scan again to remove anything.');
    return 'saved';
  }
  if (n.keep) {
    if (!quiet) toast(`${n.name} can't be staged. ${n.keep}.`, 'warn', 6000);
    return 'kept';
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
