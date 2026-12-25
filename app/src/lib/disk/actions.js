// What the Disk view can do with one item, and why it sometimes can't. Every tab, the map, the
// inspector and the right-click menu go through here, so they all give the same answer.

import { api, errText } from '../api.js';
import { app, toast, toggleStage, startScan } from '../state.svelte.js';

export const READ_ONLY = 'This is an earlier scan, shown read-only. Scan again first';

/** Why `n` can't be staged, or '' when it can. Something already staged can always be unstaged. */
export function whyNot(n) {
  if (app.staged[n.id]) return '';
  if (app.summary?.saved) return READ_ONLY;
  if (n.keep) return n.keep;
  return n.id === 0 ? 'The folder this scan started from' : '';
}

/** `toggleStage`, but it refuses what can't be staged: returns 'kept' or 'saved' then. */
export function stageItem(n, path, quiet = false) {
  const why = whyNot(n);
  if (why) {
    if (!quiet) toast(`${n.name} can't be staged. ${why}.`);
    return app.summary?.saved ? 'saved' : 'kept';
  }
  return toggleStage(n, path, quiet);
}

export const childPath = (folder, name) => (folder.endsWith('\\') ? folder + name : `${folder}\\${name}`);

const failed = (e) => toast(errText(e), 'bad');
export const reveal = (id) => api.reveal(id).catch(failed);
export const terminal = (id) => api.openTerminal(id).catch(failed);

export async function copyPath(path) {
  try {
    await navigator.clipboard.writeText(path);
    toast('Path copied.');
  } catch {
    toast("Couldn't copy the path.", 'warn');
  }
}

/** Scan the same place again, the same way. */
export const rescan = () => startScan(app.summary.meta.root_path, app.summary.meta.mode === 'mft');

/** File counts aren't kept when small files are folded into their folders. */
export const countsKnown = () => app.summary?.saved !== 'recent';
