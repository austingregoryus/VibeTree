// Thin wrappers over the Tauri commands, plus formatting and palettes shared by every view.
// Outside Tauri (a plain browser during UI work) calls go to a synthetic backend in mock.js.

import { invoke as tauriInvoke, Channel as TauriChannel } from '@tauri-apps/api/core';

export const inTauri = typeof window !== 'undefined' && !!window.__TAURI_INTERNALS__;

let mock;
async function call(cmd, args = {}) {
  if (inTauri) return tauriInvoke(cmd, args);
  mock ??= await import('./mock.js');
  return mock.invoke(cmd, args);
}

class MockChannel {
  onmessage = () => {};
}
export const Channel = inTauri ? TauriChannel : MockChannel;

export const api = {
  environment: () => call('environment'),
  scan: (target, fast, onProgress) => {
    const ch = new Channel();
    ch.onmessage = onProgress;
    return call('scan', { target, fast, onProgress: ch });
  },
  cancelScan: () => call('cancel_scan'),
  current: () => call('current'),
  children: (id, limit = 400) => call('children', { id, limit }),
  node: (id) => call('node', { id }),
  nodes: (ids) => call('nodes', { ids }),
  ancestors: (id) => call('ancestors', { id }),
  pathOf: (id) => call('path_of', { id }),
  findPath: (path) => call('find_path', { path }),
  treemap: (id, w, h, depth) => call('treemap', { id, w, h, depth }),
  topFiles: (id, n = 200) => call('top_files', { id, n }),
  breakdown: (id) => call('breakdown', { id }),
  search: (query, limit = 60) => call('search', { query, limit }),
  reveal: (id) => call('reveal', { id }),
  revealPath: (path) => call('reveal_path', { path }),
  openTerminal: (id) => call('open_terminal', { id }),
  openRecycleBin: () => call('open_recycle_bin'),
  /**
   * items: [{ id, path }] → { removed: [id], freed, failed: [path], refused: [[path, why]], error: string | null }.
   * `refused` are the failed paths VibeTree protects; a node's `keep` says the same in advance.
   */
  // `permanent` says the person was told this drive has no Recycle Bin (`summary.no_bin`) and
  // agreed; without it such items are refused.
  recycle: (items, permanent = false) => call('recycle', { items, permanent }),
  saveSnapshot: (path) => call('save_snapshot', { path }),
  /** Returns a summary whose `saved` is 'file'. Saved scans can be looked at, not acted on. */
  openSnapshot: (path) => call('open_snapshot', { path }),
  /** The last finished scan, without its small files (`saved` is 'recent'), or null. */
  reopenLast: () => call('reopen_last'),
  /** Earlier scans of the current folder: { entries: [{ id, started, mode, denied }], bytes }. */
  historyList: () => call('history_list'),
  grewSelect: (id) => call('grew_select', { id }),
  /** { old, new, delta, rows: [{ id, name, dir, old, new, delta }], more, same, other } */
  grewRows: (id, limit = 400) => call('grew_rows', { id, limit }),
  grewHotspots: (id, n = 6) => call('grew_hotspots', { id, n }),
  historyClear: () => call('history_clear'),
  /**
   * Duplicate files under folder `focus`, each at least `minBytes`. Progress: { phase: 'check' | 'compare',
   * files, files_total, bytes, bytes_total }. Result: { focus, groups: [{ size, reclaim, members: [{ id, name,
   * path, rel, alloc, mtime, linked, dir }] }], more, more_reclaim, reclaim, considered, checked, cloud, skipped, ms }.
   */
  dupesFind: (focus, minBytes, onProgress) => {
    const ch = new Channel();
    ch.onmessage = onProgress;
    return call('dupes_find', { focus, minBytes, onProgress: ch });
  },
  dupesCancel: () => call('dupes_cancel'),
  /** canonical: { id, path }, targets: [{ id, path }] → { linked: [[id, path]], freed, skipped: [[path, why]] } */
  dupesHardlink: (canonical, targets) => call('dupes_hardlink', { canonical, targets }),
  cleanupScan: () => call('cleanup_scan'),
  /** The old-drivers rule, or null. Apart from cleanupScan because Windows takes seconds to list drivers. */
  cleanupDrivers: () => call('cleanup_drivers'),
  /**
   * What could go from one drive, least regret first: { drive, total, free, scanned, steps: [{ key,
   * level: 'safe' | 'rebuild' | 'smaller' | 'yours', name, cost, path, bytes, about, admin,
   * overlaps: [[key, bytes]], reaches }] }. Keys: a rule id, `art:<id>`, `compress:<id>`, `online:<id>`
   * or `file:<id>`. See lib/cleanup/plan.js.
   */
  cleanupPlan: () => call('cleanup_plan'),
  projectArtifacts: () => call('project_artifacts'),
  wasteLenses: () => call('waste_lenses'),
  systemSpaceAudit: () => call('system_space_audit'),
  /** { compress, online }: folders the scan suggests compressing or making online-only. */
  cleanupSuggestions: () => call('cleanup_suggestions'),
  wofCompressFolder: (item, algo = 'xpress8k') => call('wof_compress_folder', { item, algo }),
  uncompressFolder: (item) => call('uncompress_folder', { item }),
  /** artifacts: [{ id, path }]; extras: [{ kind, id, path }]. Rows come back as RunResult; state is done, failed, opened or skipped. */
  cleanupRun: (ids, artifacts, extras, onItem) => {
    const ch = new Channel();
    ch.onmessage = onItem;
    return call('cleanup_run', { ids, artifacts, extras, onItem: ch });
  },
  appsList: (refresh = false) => call('apps_list', { refresh }),
  appsUninstall: (ids) => call('apps_uninstall', { ids, cancel: false }),
  appsCancel: () => call('apps_uninstall', { ids: [], cancel: true }),
  appsQueue: () => call('apps_queue_status'),
  /** Folders uninstalled programs probably left behind: { items: [Leftover], elevated }. */
  leftoversScan: () => call('leftovers_scan'),
  /** paths: [string] → { removed: [path], freed, failed: [{ path, why }], error: string | null }. Recycle Bin only. */
  leftoversRemove: (paths) => call('leftovers_remove', { paths }),
  /** Registry entries whose program is missing: { entries, checked, assoc_capped, elevated, backup_dir }. */
  regcheckScan: () => call('regcheck_scan'),
  /** ids → [{ id, state: done | failed | skipped, detail, backup }]. Each is backed up to a .reg file first. */
  regcheckFix: (ids) => call('regcheck_fix', { ids }),
  perfPoll: () => call('perf_poll'),
  perfRecord: (seconds) => call('perf_record', { seconds }),
  /** keep: turn what was recorded so far into a report. */
  perfStopRecording: (keep) => call('perf_stop_recording', { keep }),
  perfClearReport: () => call('perf_clear_report'),
  perfStartup: () => call('perf_startup'),
  /** page: 'startupapps', 'powersleep' or 'defaultapps'. */
  openSettings: (page) => call('open_settings', { page }),
};

// ---------- treemap rects (24 bytes each, little-endian) ----------

export const K_FILE = 0,
  K_DIR_HEADER = 1,
  K_DIR_INSET = 2,
  K_DIR_LEAF = 3,
  K_REST = 4;

export function decodeRects(buf) {
  const ab = buf instanceof ArrayBuffer ? buf : new Uint8Array(buf).buffer;
  const dv = new DataView(ab);
  const n = Math.floor(ab.byteLength / 24);
  const out = new Array(n);
  for (let i = 0; i < n; i++) {
    const o = i * 24;
    out[i] = {
      id: dv.getUint32(o, true),
      x: dv.getFloat32(o + 4, true),
      y: dv.getFloat32(o + 8, true),
      w: dv.getFloat32(o + 12, true),
      h: dv.getFloat32(o + 16, true),
      depth: dv.getUint8(o + 20),
      kind: dv.getUint8(o + 21),
      cat: dv.getUint8(o + 22),
      age: dv.getUint8(o + 23),
    };
  }
  return out;
}

// ---------- flags ----------

export const F = { DIR: 1, REPARSE: 2, DENIED: 4, HIDDEN: 8, SYSTEM: 16, CLOUD: 32, COMPRESSED: 64, SPARSE: 128, LINK_ALIAS: 256, GONE: 512, SHARED: 1024, WOF: 2048 };

// ---------- palettes ----------

// Indexed like analyze::Cat. Muted so blocks sit calmly together; the treemap picks dark or
// light label ink per block colour (inkFor), so any colour added here keeps 4.5:1 contrast.
export const CAT = [
  { name: 'Video', color: '#C98A7E' },
  { name: 'Images', color: '#CFAE6E' },
  { name: 'Audio', color: '#B691C2' },
  { name: 'Documents', color: '#7FA6D3' },
  { name: 'Archives & disk images', color: '#A79A82' },
  { name: 'Code & data', color: '#72B2A4' },
  { name: 'Programs & system', color: '#8D93A0' },
  { name: 'AI models', color: '#9DB27A' },
  { name: 'Other', color: '#6A6D75' },
];
export const SMALL = '#4B4D53';

// Newest is brightest: old things stand out by fading, the eye goes to what changed.
export const AGE = [
  { name: 'This week', color: '#9BD7F7' },
  { name: 'This month', color: '#7DBFE6' },
  { name: 'Last 3 months', color: '#67A3CC' },
  { name: 'This year', color: '#5886AC' },
  { name: '1–2 years', color: '#4B6B8A' },
  { name: 'Over 2 years', color: '#405569' },
];
export const AGE_UNKNOWN = '#4B4D53';

// ---------- formatting ----------

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];

/** Binary units with Explorer's labels, so numbers match what Windows shows. */
export function bytes(n, digits) {
  if (typeof n !== 'number' || !Number.isFinite(n)) return '—';
  if (n === 0) return '0 B';
  if (n < 0) return `-${bytes(-n, digits)}`;
  let i = 0;
  let v = n;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i++;
  }
  const places = (x) => digits ?? (i === 0 ? 0 : x >= 100 ? 0 : x >= 10 ? 1 : 2);
  let s = v.toFixed(places(v));
  // 1023.96 KB rounds to "1024"; say 1.00 MB instead.
  if (i < UNITS.length - 1 && Number(s) >= 1024) {
    v /= 1024;
    i++;
    s = v.toFixed(places(v));
  }
  // 99.96 rounds up to 100.0; drop the decimal like any other 3-digit number.
  if (digits == null && i > 0 && Number(s) >= 100 && s.includes('.')) s = Number(s).toFixed(0);
  else if (digits == null && i > 0 && Number(s) >= 10 && s.split('.')[1]?.length === 2) s = Number(s).toFixed(1);
  return `${s} ${UNITS[i]}`;
}

export function count(n) {
  return (n ?? 0).toLocaleString('en-US');
}

export function plural(n, word, many = word + 's') {
  return `${count(n)} ${n === 1 ? word : many}`;
}

const DAY = 86400;

export function nowUnix() {
  return Math.floor(Date.now() / 1000);
}

/** "Today", "3 days ago", "5 months ago", "2 years ago". */
export function ago(unix) {
  if (typeof unix !== 'number' || !Number.isFinite(unix) || unix <= 0) return '—';
  const diff = nowUnix() - unix;
  // File times can run a little ahead of the clock; far ahead is worth saying.
  if (diff < -DAY) return 'In the future';
  if (diff < 0) return 'Just now';
  const d = Math.floor(diff / DAY);
  if (d <= 0) return 'Today';
  if (d === 1) return 'Yesterday';
  if (d < 14) return `${d} days ago`;
  if (d < 60) return `${Math.round(d / 7)} weeks ago`;
  if (d < 365) return `${Math.round(d / 30.4)} months ago`;
  const y = d / 365;
  return y < 2 ? '1 year ago' : `${Math.floor(y)} years ago`;
}

export function date(unix) {
  if (!unix || unix <= 0) return '—';
  return new Date(unix * 1000).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
}

export function duration(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) return '—';
  if (ms === 0) return '0 ms';
  if (Math.round(ms) < 1000) return `${Math.max(1, Math.round(ms))} ms`;
  const t = Math.round(ms / 1000); // whole seconds, rounded once so 59.6 s never prints "60 s"
  if (t < 60) {
    const s = ms / 1000;
    return s < 9.95 ? `${s.toFixed(1)} s` : `${t} s`;
  }
  const m = Math.floor(t / 60);
  const sec = t % 60;
  if (m < 60) return sec ? `${m} min ${sec} s` : `${m} min`;
  const h = Math.floor(m / 60);
  return m % 60 ? `${h} h ${m % 60} min` : `${h} h`;
}

export function pct(part, whole) {
  if (!whole) return 0;
  return Math.max(0, Math.min(100, (part / whole) * 100));
}

export function errText(e) {
  return typeof e === 'string' ? e : e?.message ?? String(e);
}
