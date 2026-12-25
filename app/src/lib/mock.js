// Synthetic backend for working on the UI in a plain browser. Labelled sample data only;
// the real app never loads this file.

const GB = 1024 ** 3,
  MB = 1024 ** 2;
const now = Math.floor(Date.now() / 1000);
let seed = 7;
const rnd = () => ((seed = (seed * 16807) % 2147483647) / 2147483647);

const N = []; // {name, parent, kids:[], dir, own, mtime, flags}
function add(parent, name, dir, own = 0, age = 30) {
  const id = N.length;
  N.push({ name, parent, kids: [], dir, own, mtime: now - Math.floor(age * 86400 * (0.5 + rnd())), flags: dir ? 1 : 0 });
  if (parent >= 0) N[parent].kids.push(id);
  return id;
}
function files(parent, n, ext, avg, age) {
  for (let i = 0; i < n; i++) add(parent, `${ext.split('.')[0]}${i + 1}.${ext.split('.').pop()}`, false, Math.floor(avg * (0.2 + rnd() * 1.6)), age);
}
function dirs(parent, names, fill) {
  for (const n of names) fill(add(parent, n, true));
}

const root = add(-1, 'C:\\', true);
const users = add(root, 'Users', true);
const me = add(users, 'alex', true);
const projects = add(me, 'Projects', true);
for (const [p, kind, age] of [
  ['vibetree', 'rust', 1],
  ['webapp', 'node', 40],
  ['planner', 'node', 120],
  ['dashboard', 'node', 200],
  ['scraper', 'py', 300],
  ['chat-bot', 'node', 500],
  ['old-site', 'node', 900],
]) {
  const d = add(projects, p, true, 0, age);
  add(d, kind === 'rust' ? 'Cargo.toml' : kind === 'py' ? 'pyproject.toml' : 'package.json', false, 2000, age);
  add(d, '.git', true, 0, age);
  files(add(d, 'src', true, 0, age), 30, 'mod.ts', 12000, age);
  const art = add(d, kind === 'rust' ? 'target' : kind === 'py' ? '.venv' : 'node_modules', true, 0, age);
  for (let i = 0; i < 12; i++) files(add(art, `pkg-${i}`, true, 0, age), 6, 'lib.js', (kind === 'rust' ? 60 : 9) * MB * rnd(), age);
}
const vids = add(me, 'Videos', true);
files(add(vids, 'Captures', true), 14, 'clip.mp4', 2.2 * GB, 200);
files(vids, 6, 'render.mov', 4 * GB, 600);
files(add(me, 'Pictures', true), 120, 'IMG.jpg', 6 * MB, 400);
const dl = add(me, 'Downloads', true);
files(dl, 8, 'setup.exe', 300 * MB, 300);
files(dl, 4, 'ubuntu.iso', 4.5 * GB, 700);
files(dl, 40, 'invoice.pdf', 2 * MB, 100);
const appdata = add(me, 'AppData', true);
const local = add(appdata, 'Local', true);
dirs(local, ['npm-cache', 'pnpm', 'uv', 'Temp', 'go-build'], (d) => files(d, 30, 'blob.bin', 300 * MB * rnd(), 60));
const ollama = add(add(me, '.ollama', true), 'models', true);
files(ollama, 4, 'model.gguf', 7 * GB, 90);
const win = add(root, 'Windows', true);
dirs(win, ['System32', 'WinSxS', 'SoftwareDistribution', 'Installer'], (d) => files(d, 50, 'lib.dll', 80 * MB * rnd(), 400));
const pf = add(root, 'Program Files', true);
dirs(pf, ['Adobe', 'NVIDIA Corporation', 'Microsoft Office', 'Docker', 'JetBrains'], (d) => files(d, 25, 'app.dll', 120 * MB * rnd(), 250));
add(root, 'pagefile.sys', false, 24 * GB, 1);
add(root, 'hiberfil.sys', false, 12.8 * GB, 3);
files(add(root, 'Games', true), 10, 'pak.pak', 6 * GB, 150);

// Totals, then children sorted by size.
const alloc = new Float64Array(N.length),
  fcount = new Uint32Array(N.length),
  newest = new Float64Array(N.length);
for (let i = N.length - 1; i >= 0; i--) {
  const n = N[i];
  alloc[i] += n.own;
  if (!n.dir) fcount[i] += 1;
  newest[i] = Math.max(newest[i], n.mtime);
  if (n.parent >= 0) {
    alloc[n.parent] += alloc[i];
    fcount[n.parent] += fcount[i];
    newest[n.parent] = Math.max(newest[n.parent], newest[i]);
  }
}
for (const n of N) n.kids.sort((a, b) => alloc[b] - alloc[a]);
const gone = new Set();
const live = (i) => N[i].kids.filter((k) => !gone.has(k));

const EXT = { mp4: 0, mov: 0, jpg: 1, pdf: 3, iso: 4, ts: 5, js: 5, toml: 5, json: 5, exe: 6, dll: 6, sys: 6, gguf: 7 };
const cat = (i) => (N[i].dir ? 255 : EXT[N[i].name.split('.').pop()] ?? 8);
const path = (i) => {
  const parts = [];
  for (let c = i; c >= 0; c = N[c].parent) parts.unshift(N[c].name);
  return parts[0] + parts.slice(1).join('\\');
};
const dto = (i) => ({
  id: i,
  name: N[i].name,
  alloc: alloc[i],
  size: alloc[i],
  files: fcount[i],
  mtime: N[i].dir ? newest[i] : N[i].mtime,
  flags: N[i].flags,
  dir: N[i].dir,
  kids: live(i).length,
  parent: N[i].parent >= 0 ? N[i].parent : null,
  cat: cat(i),
  keep: keep(i),
});
/** Like protect::refusal: why an item can't be moved to the Recycle Bin, or null. */
function keep(i) {
  const p = path(i).toLowerCase();
  if (/^c:\\(pagefile|swapfile)\.sys$/.test(p)) return "Windows' memory file. Cleanup, Windows features shows how to shrink it";
  if (p === 'c:\\hiberfil.sys') return 'The hibernation file. Turn it off in Cleanup, Windows features';
  if (i === 0) return 'A whole drive';
  if (/^c:\\windows(\\|$)/.test(p)) return 'Part of Windows';
  if (p === 'c:\\users') return 'Holds every user account';
  if (/^c:\\users\\[^\\]+(\\(appdata(\\(local|roaming|locallow))?|documents|desktop|downloads|pictures|videos|music))?$/.test(p)) return 'One of the main folders of a user account';
  if (p === 'c:\\program files') return 'Holds installed programs. Uninstall them in Apps instead';
  return null;
}
const ageBucket = (t) => {
  const d = (now - t) / 86400;
  return d < 7 ? 0 : d < 31 ? 1 : d < 92 ? 2 : d < 365 ? 3 : d < 730 ? 4 : 5;
};

function squarify(areas, x, y, w, h) {
  const out = [];
  let i = 0;
  while (i < areas.length) {
    const side = Math.max(Math.min(w, h), 1e-6);
    const worst = (s, mx, mn) => Math.max((side * side * mx) / (s * s), (s * s) / (side * side * mn));
    let sum = areas[i],
      mx = areas[i],
      mn = areas[i],
      cur = worst(sum, mx, mn),
      j = i + 1;
    while (j < areas.length) {
      const a = areas[j];
      const nx = worst(sum + a, Math.max(mx, a), Math.min(mn, a));
      if (nx > cur) break;
      sum += a;
      mx = Math.max(mx, a);
      mn = Math.min(mn, a);
      cur = nx;
      j++;
    }
    const thick = j === areas.length ? (w >= h ? w : h) : sum / side;
    if (w >= h) {
      let yy = y;
      for (let k = i; k < j; k++) {
        const hh = k + 1 === j ? y + h - yy : areas[k] / thick;
        out.push([x, yy, thick, hh]);
        yy += hh;
      }
      x += thick;
      w = Math.max(w - thick, 0);
    } else {
      let xx = x;
      for (let k = i; k < j; k++) {
        const ww = k + 1 === j ? x + w - xx : areas[k] / thick;
        out.push([xx, y, ww, thick]);
        xx += ww;
      }
      y += thick;
      h = Math.max(h - thick, 0);
    }
    i = j;
  }
  return out;
}

/** The category that takes the most space under folder `i`, like Tree::main_kind. */
function mainKind(i) {
  const sums = {};
  subtree(i, (c) => !N[c].dir && (sums[cat(c)] = (sums[cat(c)] ?? 0) + alloc[c]));
  const best = Object.entries(sums).sort((x, y) => y[1] - x[1])[0];
  return best?.[1] ? +best[0] : 255;
}
function layout(rootId, W, H, maxDepth) {
  const out = [];
  const place = (d, x, y, w, h, depth) => {
    const total = alloc[d];
    if (total <= 0) return;
    const scale = (w * h) / total;
    const ids = [],
      areas = [];
    let rest = 0,
      restN = 0;
    for (const c of live(d)) {
      const a = alloc[c] * scale;
      if (a <= 0) continue;
      if (!restN && a >= 30) {
        ids.push(c);
        areas.push(a);
      } else {
        rest += a;
        restN++;
      }
    }
    if (restN) areas.push(rest);
    squarify(areas, x, y, w, h).forEach(([rx, ry, rw, rh], k) => {
      if (k === ids.length) return out.push({ id: d, x: rx, y: ry, w: rw, h: rh, depth, kind: 4, cat: 255, age: 255 });
      const id = ids[k];
      const age = ageBucket(N[id].dir ? newest[id] : N[id].mtime);
      if (!N[id].dir) return out.push({ id, x: rx, y: ry, w: rw, h: rh, depth, kind: 0, cat: cat(id), age });
      const nest = depth < maxDepth && live(id).length > 0;
      let kind = 3,
        inner = null;
      if (nest && rw >= 90 && rh >= 44) (kind = 1), (inner = [rx + 1, ry + 18, rw - 2, rh - 19]);
      else if (nest && rw >= 10 && rh >= 10) (kind = 2), (inner = [rx + 1, ry + 1, rw - 2, rh - 2]);
      out.push({ id, x: rx, y: ry, w: rw, h: rh, depth, kind, cat: kind === 3 ? mainKind(id) : 255, age });
      if (inner && inner[2] * inner[3] >= 30) place(id, ...inner, depth + 1);
    });
  };
  place(rootId, 0, 0, W, H, 1);
  const buf = new ArrayBuffer(out.length * 24);
  const dv = new DataView(buf);
  out.forEach((r, i) => {
    const o = i * 24;
    dv.setUint32(o, r.id, true);
    [r.x, r.y, r.w, r.h].forEach((v, k) => dv.setFloat32(o + 4 + k * 4, v, true));
    [r.depth, r.kind, r.cat, r.age].forEach((v, k) => dv.setUint8(o + 20 + k, v));
  });
  return buf;
}
function subtree(i, fn) {
  if (gone.has(i)) return;
  fn(i);
  for (const k of N[i].kids) subtree(k, fn);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let scanned = false;
let recent = false; // the open scan is an earlier one
// `?nobin` in the address pretends the drive has no Recycle Bin, as on a USB stick or a share.
const NO_BIN = location.search.includes('nobin');

const CLEAN = [
  ['pnpm', 'dev', 'pnpm store', 20.5 * GB, 'rebuildable', false, false],
  ['uv', 'dev', 'uv cache', 20.4 * GB, 'rebuildable', false, true],
  ['temp-user', 'temp', 'Your temp folder', 11.9 * GB, 'rebuildable', false, true],
  ['go', 'dev', 'Go caches', 8.5 * GB, 'rebuildable', false, true],
  ['ollama', 'ai', 'Ollama models', 28 * GB, 'redownload', false, false],
  ['recycle', 'system', 'Recycle Bin', 7.2 * GB, 'permanent', false, false],
  ['npm', 'dev', 'npm cache', 3.1 * GB, 'rebuildable', false, true],
  ['wu-download', 'system', 'Windows Update downloads', 2.4 * GB, 'rebuildable', true, true],
  ['drivers', 'system', 'Old driver versions', 762 * MB, 'permanent', true, false],
  ['winsxs', 'system', 'Superseded components', 0, 'permanent', true, false],
  ['chrome', 'browsers', 'Chrome cache', 1.6 * GB, 'rebuildable', false, true],
  ['shaders', 'temp', 'Shader caches', 900 * MB, 'rebuildable', false, false],
  ['virtual-disks', 'windows', 'WSL and Docker virtual disks', 43 * GB, 'guide', false, false],
  ['hibernation', 'windows', 'Hibernation file', 12.7 * GB, 'setting', true, false],
  ['reserved-storage', 'windows', 'Reserved storage', 7 * GB, 'setting', true, false],
  ['restore-points', 'windows', 'System restore points', 0, 'setting', false, false],
  ['page-file', 'windows', 'Page file', 16 * GB, 'setting', false, false],
  ['memory-dmp', 'temp', 'Full memory dump', 2.1 * GB, 'rebuildable', true, true],
  ['adobe-media', 'apps', 'Adobe media cache', 6.3 * GB, 'rebuildable', false, true],
  ['steam-web', 'apps', 'Steam web cache', 577 * MB, 'rebuildable', false, true],
];

// Wording copied from the real rules in crates/vt-core/src/cleanup.rs: [what, cost, how].
const CLEAN_TEXT = {
  pnpm: ["pnpm's shared package store. Projects hard-link into it.", 'Space only comes back for packages no project still links to.', 'Empties %LOCALAPPDATA%\\pnpm\\store'],
  uv: ['Packages and Python builds uv has cached.', 'The next uv sync downloads them again.', 'Empties %LOCALAPPDATA%\\uv\\cache'],
  go: ["Go's build cache and module download cache.", 'The next build recompiles and downloads.', 'Empties %LOCALAPPDATA%\\go-build and ~\\go\\pkg\\mod'],
  npm: ['Packages npm has downloaded before.', 'The next install downloads them again.', 'Empties %LOCALAPPDATA%\\npm-cache'],
};

const APPS = [
  ['Adobe Creative Cloud', 'Adobe Inc.', 9.8 * GB, 'needs', 'Win32', 410, 1],
  ['Docker Desktop', 'Docker Inc.', 6.1 * GB, 'silent', 'MSI', 3, 3],
  ['NVIDIA App', 'NVIDIA Corporation', 1.4 * GB, 'silent', 'NSIS', 1, 3],
  ['Unity Hub', 'Unity Technologies', 3.2 * GB, 'silent', 'NSIS', 640, 2],
  ['Blender', 'Blender Foundation', 1.1 * GB, 'silent', 'MSI', 220, 2],
  ['Zoom Workplace', 'Zoom Video Communications', 420 * MB, 'silent', 'MSI', 0, 0],
  ['Epic Games Launcher', 'Epic Games, Inc.', 2.6 * GB, 'silent', 'MSI', 0, 0],
  ['Audacity', 'Audacity Team', 110 * MB, 'silent', 'Inno Setup', 900, 1],
  ['Discord', 'Discord Inc.', 380 * MB, 'silent', 'Squirrel', 2, 3],
  ['Steam', 'Valve Corporation', 1.2 * GB, 'needs', 'Steam', 30, 2],
  ['Microsoft Teams classic', 'Microsoft', 640 * MB, 'silent', 'Squirrel', 0, 0],
  ['Visual Studio Code', 'Microsoft', 520 * MB, 'silent', 'Inno Setup', 0, 3],
  ['Python 3.11.9', 'Python Software Foundation', 210 * MB, 'silent', 'MSI', 380, 1],
  ['OBS Studio', 'OBS Project', 480 * MB, 'silent', 'NSIS', 160, 2],
];
let queue = [];

// ---------- leftovers & broken registry entries ----------

const USER = 'C:\\Users\\alex\\AppData';
let LEFTOVERS = [
  // name, root, bytes, days since the last change, confidence
  ['Sample Old Game Launcher', 'Local', 2.4 * GB, 540, 2],
  ['SampleVideoTool', 'Roaming', 610 * MB, 400, 2],
  ['Sample Studio Cache', 'LocalLow', 180 * MB, 130, 1],
  ['SampleSync', 'Local', 42 * MB, 220, 1],
  ['Sample Printer Suite', 'ProgramData', 1.1 * GB, 900, 2],
].map(([name, root, b, days, confidence]) => {
  const base = root === 'ProgramData' ? 'C:\\ProgramData' : `${USER}\\${root}`;
  return {
    path: `${base}\\${name}`,
    name,
    root,
    bytes: b,
    files: Math.floor(b / (180 * 1024)),
    size_source: root === 'Local' ? 'scan' : 'measured',
    newest: now - days * 86400,
    confidence,
    evidence: `Sample: no installed program has this name or lives in it, nothing running or starting with Windows comes from it, and nothing inside has changed in ${days} days.`,
    removable: root !== 'ProgramData',
  };
});
let REG = [
  ['run|HKCU|Sample Updater', 'run', 'HKCU', 'Sample Updater', 'C:\\Users\\alex\\AppData\\Local\\SampleUpdater\\update.exe', '"C:\\Users\\alex\\AppData\\Local\\SampleUpdater\\update.exe" --background', 'broken'],
  ['run|HKLM32|SampleTray', 'run', 'HKLM32', 'SampleTray', 'C:\\Program Files (x86)\\Sample\\tray.exe', 'C:\\Program Files (x86)\\Sample\\tray.exe /min', 'broken'],
  ['uninstall|HKLM64|{0SAMPLE-0000}', 'uninstall', 'HKLM64', 'Sample Photo Editor 3', 'C:\\Program Files\\Sample Photo\\uninst.exe', '"C:\\Program Files\\Sample Photo\\uninst.exe"', 'broken'],
  ['apppaths|HKCU|samplecli.exe', 'apppaths', 'HKCU', 'samplecli.exe', 'D:\\Tools\\samplecli.exe', 'D:\\Tools\\samplecli.exe', 'broken'],
  ['assoc|HKCU|SampleDoc.File', 'assoc', 'HKCU', 'SampleDoc.File', 'C:\\Program Files\\SampleDoc\\doc.exe', '"C:\\Program Files\\SampleDoc\\doc.exe" "%1"', 'broken'],
  ['run|HKCU|Sample Backup', 'run', 'HKCU', 'Sample Backup', 'E:\\Backup\\agent.exe', 'E:\\Backup\\agent.exe', 'unknown'],
].map(([id, kind, root, name, target, command, status]) => {
  const machine = root !== 'HKCU';
  const soft = root === 'HKCU' ? 'HKEY_CURRENT_USER\\Software' : root === 'HKLM32' ? 'HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node' : 'HKEY_LOCAL_MACHINE\\SOFTWARE';
  const sub = {
    run: 'Microsoft\\Windows\\CurrentVersion\\Run',
    uninstall: `Microsoft\\Windows\\CurrentVersion\\Uninstall\\${id.split('|')[2]}`,
    apppaths: `Microsoft\\Windows\\CurrentVersion\\App Paths\\${name}`,
    assoc: `Classes\\${name}\\shell\\open\\command`,
  }[kind];
  const evidence =
    status === 'unknown'
      ? `Sample: it's on drive E:, which isn't connected right now, so VibeTree can't check whether ${target} is still there. It is left alone.`
      : kind === 'assoc'
        ? `Sample: opens this kind of file with ${target}, which doesn't exist. Pick another app for it in Settings → Default apps.`
        : `Sample: points at ${target}, which doesn't exist.`;
  return { id, kind, root, machine, name, key: `${soft}\\${sub}`, value: kind === 'run' ? name : '', command, target, status, evidence, fixable: status === 'broken' && kind !== 'assoc' };
});

// ---------- Speed view ----------

const PERF_APPS = [
  // name, exe, processes, cpu %, memory, io bytes/s
  ['Sample Browser', 'browser.exe', 38, 4.2, 5.6 * GB, 420e3],
  ['Sample Build Tool', 'builder.exe', 1, 9.5, 1.1 * GB, 2.4e6],
  ['Microsoft Defender Antivirus', 'MsMpEng.exe', 1, 1.8, 410 * MB, 1.1e6],
  ['Sample Chat', 'chat.exe', 6, 0.6, 780 * MB, 12e3],
  ['Desktop Window Manager', 'dwm.exe', 1, 1.1, 160 * MB, 0],
  ['Service Host: Windows Update', 'svchost.exe', 1, 0.3, 48 * MB, 90e3],
  ['Sample Editor', 'editor.exe', 9, 0.9, 1.4 * GB, 30e3],
  ['Windows Explorer', 'explorer.exe', 1, 0.4, 210 * MB, 4e3],
  ['System', 'System', 1, 0.7, 12e3, 60e3],
  ['Memory Compression', 'Memory Compression', 1, 0, 620 * MB, 0],
];
const PERF_STARTUP = [
  ['Sample Chat', 'Run key (you)', true, 'C:\\Users\\alex\\AppData\\Local\\SampleChat\\chat.exe --minimized'],
  ['Sample Cloud Drive', 'Run key (you)', true, 'C:\\Program Files\\SampleDrive\\drive.exe /background'],
  ['Security notification icon', 'Run key (all users)', true, '%windir%\\system32\\SecurityHealthSystray.exe'],
  ['Sample Updater', 'Run key (all users, 32-bit)', false, 'C:\\Program Files (x86)\\Sample\\update.exe'],
  ['Sample Notes', 'Startup folder (you)', true, 'C:\\Users\\alex\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup\\Sample Notes.lnk'],
].map(([name, location, enabled, command]) => ({ name, location, enabled, command }));
const perf = { history: [], rec: null, report: null, t: 0 };

function perfSample() {
  perf.t++;
  const wave = (k) => 0.75 + 0.5 * Math.abs(Math.sin(perf.t / k));
  const apps = PERF_APPS.map(([name, exe, procs, cpu, mem, io], i) => ({
    key: `${exe}:${i}`,
    name,
    exe,
    path: exe.includes('.') ? `C:\\Program Files\\Sample\\${exe}` : null,
    services: [],
    procs,
    cpu: cpu * wave(3 + i),
    mem: Math.round(mem * (name === 'Sample Editor' ? 1 + perf.t / 400 : 1)),
    commit: mem,
    io: io * wave(5 + i),
    faults: 0,
    max_handles: 900,
  }));
  const cpu = apps.reduce((s, a) => s + a.cpu, 0) + 3;
  return {
    at: Date.now(),
    secs: 1,
    cpu,
    cores: 12,
    mem_total: 32 * GB,
    mem_avail: 7.4 * GB,
    commit: 26 * GB,
    commit_limit: 40 * GB,
    pages_in: 40 * wave(4),
    disk_busy: 18 * wave(2),
    disk: 'C:',
    cpu_perf: 96,
    procs: 214,
    apps,
  };
}

const PERF_LIVE = [
  {
    id: 'cpu-app:builder.exe:1',
    severity: 'warn',
    title: 'Sample Build Tool is keeping the processor busy',
    detail: 'It used 10% of the processor on average, about 1.1 of 12 cores, for 100% of the last 60 seconds.',
    advice: "If you aren't using it, close it. If it stays this busy while you're not doing anything in it, restarting or updating it often helps.",
    action: null,
    temporary: false,
    apps: ['builder.exe:1'],
  },
  {
    id: 'startup-many',
    severity: 'info',
    title: '18 programs start with Windows',
    detail: 'Each one adds to sign-in time, and many keep running in the background afterwards.',
    advice: "Turn off the ones you don't need right away. Turning one off doesn't uninstall it; you can still open it yourself.",
    action: { kind: 'settings', page: 'startupapps', label: 'Open Startup apps' },
    temporary: false,
    apps: [],
  },
];

function perfReport(rec) {
  const w = perf.history.slice(-rec.n);
  const avg = (f) => w.reduce((s, x) => s + f(x), 0) / w.length;
  return {
    started: rec.started,
    seconds: rec.n,
    samples: rec.n,
    cpu: avg((s) => s.cpu),
    mem_used: avg((s) => s.mem_total - s.mem_avail),
    mem_total: 32 * GB,
    apps: w[w.length - 1].apps.map((a) => ({ ...a, cpu_peak: a.cpu * 1.4, seen: rec.n })),
    findings: [
      PERF_LIVE[0],
      {
        id: 'mem-growth:editor.exe:6',
        severity: 'warn',
        title: "Sample Editor's memory keeps growing",
        detail: `It went from 1.40 GB to 1.71 GB in ${rec.n} seconds and didn't come back down.`,
        advice: 'Some growth is normal while an app opens files or loads pages. If it keeps climbing for many minutes, it may be leaking memory: save your work and restart it.',
        action: null,
        temporary: false,
        apps: ['editor.exe:6'],
      },
      {
        id: 'cpu-app:MsMpEng.exe:2',
        severity: 'info',
        title: 'Microsoft Defender Antivirus is keeping the processor busy',
        detail: 'It used 2% of the processor on average for 80% of the recording.',
        advice: 'This is a Microsoft Defender scan. It usually finishes on its own, and leaving the PC on and idle for a while lets it finish sooner.',
        action: null,
        temporary: true,
        apps: ['MsMpEng.exe:2'],
      },
    ],
  };
}

function perfPoll() {
  const s = perfSample();
  perf.history.push(s);
  if (perf.history.length > 300) perf.history.shift();
  if (perf.rec && ++perf.rec.n >= perf.rec.want) {
    perf.report = perfReport(perf.rec);
    perf.rec = null;
  }
  const live = perf.history.slice(-60);
  return {
    sample: s,
    history: live.map((x) => ({ cpu: x.cpu, mem: (1 - x.mem_avail / x.mem_total) * 100, disk: x.disk_busy })),
    findings: live.length >= 10 ? PERF_LIVE : PERF_LIVE.slice(1),
    window: live.length,
    min_window: 10,
    recording: perf.rec ? { elapsed: perf.rec.n, total: perf.rec.want } : null,
    report: perf.report,
    uptime_secs: 3 * 86400 + 5 * 3600,
    power: { saver_plan: false, battery_saver: false, on_battery: false },
    startup_enabled: 18,
    startup_total: 23,
  };
}

let cleaning = false;
let scanning = false;
const dupes = { running: false, cancel: false };

// Duplicates: files with the same name under the folder stand in for copies. At most four
// copies a group, the smallest one's size for all of them, and one copy shown as a hard link.
async function dupesFind(a) {
  if (dupes.running) throw 'Already looking for duplicates.';
  dupes.running = true;
  dupes.cancel = false;
  try {
    const t0 = Date.now();
    const byName = new Map();
    let considered = 0;
    subtree(a.focus, (i) => {
      if (N[i].dir || alloc[i] < a.minBytes) return;
      considered++;
      if (!byName.has(N[i].name)) byName.set(N[i].name, []);
      byName.get(N[i].name).push(i);
    });
    const sets = [...byName.values()].filter((v) => v.length > 1).map((v) => v.slice(0, 4));
    const checked = sets.reduce((n, v) => n + v.length, 0);
    const bytesTotal = sets.reduce((n, v) => n + v.length * Math.min(...v.map((i) => alloc[i])), 0);
    const steps = 16;
    for (let k = 0; k <= steps; k++) {
      if (dupes.cancel) throw 'Cancelled.';
      const compare = k > steps / 3;
      const f = compare ? (k - steps / 3) / (steps - steps / 3) : k / (steps / 3);
      a.onProgress.onmessage({ phase: compare ? 'compare' : 'check', files: Math.floor(checked * f), files_total: checked, bytes: Math.floor((compare ? bytesTotal : checked * 128 * 1024) * f), bytes_total: compare ? bytesTotal : checked * 128 * 1024 });
      await sleep(100);
    }
    const base = path(a.focus);
    const groups = sets
      .map((v, k) => {
        const size = Math.min(...v.map((i) => alloc[i]));
        const members = v
          .filter((i) => !gone.has(i))
          .map((i, j) => ({ id: i, name: N[i].name, path: path(i), rel: path(i).slice(base.length).replace(/^\\/, ''), alloc: size, mtime: N[i].mtime, linked: k === 2 && j === 0, dir: false }));
        const linked = members.some((m) => m.linked);
        const reclaim = members.length < 2 ? 0 : members.filter((m) => !m.linked).length * size - (linked ? 0 : size);
        return { size, reclaim, members };
      })
      .filter((g) => g.members.length > 1)
      .sort((x, y) => y.reclaim - x.reclaim);
    const shown = groups.slice(0, 500),
      rest = groups.slice(500);
    const sum = (gs) => gs.reduce((n, g) => n + g.reclaim, 0);
    return { focus: a.focus, groups: shown, more: rest.length, more_reclaim: sum(rest), reclaim: sum(groups), considered, checked, cloud: 2, skipped: 1, ms: Date.now() - t0 };
  } finally {
    dupes.running = false;
  }
}

export async function invoke(cmd, a) {
  // Like the backend: a second scan while one runs is refused.
  if (cmd !== 'scan') return run(cmd, a);
  if (scanning) throw 'A scan is already running.';
  scanning = true;
  try {
    return await run(cmd, a);
  } finally {
    scanning = false;
  }
}

// "What grew": a made-up earlier size for each item, a few of them new.
function oldOf(i) {
  if (i > 0 && i % 9 === 0) return null;
  return Math.floor(alloc[i] * (0.55 + ((i * 37) % 60) / 100));
}

async function run(cmd, a) {
  switch (cmd) {
    case 'environment':
      return {
        elevated: false,
        volumes: [
          { root: 'C:\\', label: 'Windows', fs: 'NTFS', kind: 'local', total: 1863 * GB, free: 341 * GB },
          { root: 'D:\\', label: 'Projects', fs: 'NTFS', kind: 'local', total: 3726 * GB, free: 1210 * GB },
          { root: 'E:\\', label: 'Backup', fs: 'exFAT', kind: 'removable', total: 931 * GB, free: 700 * GB },
          { root: '\\\\nas\\media', label: 'media', fs: 'SMB', kind: 'network', total: 8000 * GB, free: 2100 * GB },
        ],
      };
    case 'scan': {
      const total = N.length;
      for (let k = 0; k <= 20; k++) {
        a.onProgress.onmessage({ phase: a.fast ? 'table' : 'walk', files: Math.floor((fcount[0] * k) / 20), dirs: Math.floor(k * 40), bytes: (alloc[0] * k) / 20, records: Math.floor((total * k) / 20), records_total: a.fast ? total : 0, current: 'C:\\Users\\alex\\Projects\\webapp\\node_modules\\pkg-' + k });
        await sleep(70);
      }
      scanned = true;
      recent = false;
      return { root: dto(0), meta: { root_path: 'C:\\', mode: a.fast ? 'mft' : 'walk', started: now, duration_ms: 1480, denied: 3, volume_total: 1863 * GB, volume_free: 1863 * GB - alloc[0] * 1.04 }, nodes: N.length, saved: null, no_bin: NO_BIN };
    }
    case 'current':
      return scanned ? invoke(recent ? 'reopen_last' : 'scan', { again: true, fast: false, onProgress: { onmessage() {} } }) : null;
    case 'find_path': {
      const p = String(a.path).toLowerCase();
      const i = N.findIndex((_, i) => path(i).toLowerCase() === p);
      return i < 0 || gone.has(i) ? null : i;
    }
    case 'reopen_last':
      // `?last` in the address shows the app as it starts with an earlier scan.
      if (!a?.again && (scanned || !location.search.includes('last'))) return null;
      scanned = recent = true;
      return { root: dto(0), meta: { root_path: 'C:\\', mode: 'mft', started: now - 3 * 3600, duration_ms: 1480, denied: 0, volume_total: 1863 * GB, volume_free: 1863 * GB - alloc[0] * 1.04 }, nodes: N.length, saved: 'recent', no_bin: NO_BIN };
    case 'cancel_scan':
      return null;
    case 'children': {
      const k = live(a.id);
      return { items: k.slice(0, a.limit).map(dto), total: k.length };
    }
    case 'node':
      return dto(a.id);
    case 'nodes':
      return a.ids.filter((i) => i < N.length).map(dto);
    case 'ancestors': {
      const out = [];
      for (let c = a.id; c >= 0; c = N[c].parent) out.unshift(dto(c));
      return out;
    }
    case 'path_of':
      return path(a.id);
    case 'treemap':
      return layout(a.id, a.w, a.h, a.depth);
    case 'top_files': {
      const f = [];
      subtree(a.id, (i) => !N[i].dir && f.push(i));
      f.sort((x, y) => alloc[y] - alloc[x]);
      return f.slice(0, a.n).map((i) => [dto(i), path(N[i].parent)]);
    }
    case 'breakdown': {
      const cats = new Array(9).fill(0),
        ages = new Array(7).fill(0),
        ext = {};
      subtree(a.id, (i) => {
        if (N[i].dir) return;
        const c = cat(i);
        cats[c] += alloc[i];
        ages[ageBucket(N[i].mtime)] += alloc[i];
        const e = N[i].name.split('.').pop();
        ext[e] ??= { ext: e, cat: c, bytes: 0, files: 0 };
        ext[e].bytes += alloc[i];
        ext[e].files++;
      });
      return { cats, cat_names: [], exts: Object.values(ext).sort((x, y) => y.bytes - x.bytes), ages, age_names: [] };
    }
    case 'search': {
      const q = a.query.toLowerCase();
      return N.map((_, i) => i)
        .filter((i) => !gone.has(i) && N[i].name.toLowerCase().includes(q))
        .sort((x, y) => alloc[y] - alloc[x])
        .slice(0, a.limit)
        .map((i) => [dto(i), path(N[i].parent ?? 0)]);
    }
    case 'recycle': {
      // items: [{ id, path }]. A stale id/path pair is refused; the pagefile is "locked".
      const removed = [],
        failed = [],
        refused = [];
      let freed = 0;
      for (const { id, path: p } of a.items) {
        const same = N[id] && path(id).toLowerCase() === String(p).toLowerCase();
        const why = !same ? null : (keep(id) ?? (NO_BIN && !a.permanent ? 'This drive has no Recycle Bin, so removing it would delete it for good' : null));
        if (why) refused.push([p, why]);
        if (!same || why) {
          failed.push(p);
          continue;
        }
        const covered = (() => {
          for (let c = id; c >= 0; c = N[c].parent) if (gone.has(c)) return true;
          return false;
        })();
        if (!covered) {
          freed += alloc[id];
          gone.add(id);
          for (let c = N[id].parent; c >= 0; c = N[c].parent) alloc[c] -= alloc[id];
        }
        removed.push(id);
      }
      return { removed, freed, failed, refused, error: failed.length > refused.length ? 'Windows stopped before every item was removed.' : null };
    }
    case 'reveal':
    case 'reveal_path':
    case 'open_terminal':
    case 'open_recycle_bin':
    case 'save_snapshot':
      return null;
    case 'waste_lenses': {
      const old = (i, more) => ({ id: i, name: N[i].name, path: path(i), bytes: alloc[i], mtime: now - 75 * 86400, ...more });
      const inDl = N[dl].kids.filter((i) => !gone.has(i) && !N[i].dir);
      return {
        installers: inDl.filter((i) => /\.(iso|msi|exe)$/.test(N[i].name)).map((i) => old(i, { kind: /iso$/.test(N[i].name) ? 'archive' : 'installer', installed_app: /exe$|msi$/.test(N[i].name) ? 'Sample app' : null })),
        archives: inDl.filter((i) => /\.zip$/.test(N[i].name)).map((i) => old(i, { folder_name: N[i].name.replace(/\.zip$/, ''), folder_bytes: alloc[i] * 3 })),
      };
    }
    case 'system_space_audit':
      return { mode: 'walk', volume_total: 1000 * GB, volume_used: 620 * GB, scanned: 582 * GB, unaccounted: 38 * GB, hiberfil: 12.8 * GB, pagefile: 8.5 * GB, svi: 0, system_files_in_scan: false };
    case 'wof_compress_folder':
      return { done: 420, failed: 2, links: 0, before: 8.4 * GB, after: 4.9 * GB, freed: 3.5 * GB };
    case 'uncompress_folder':
      return { done: 420, failed: 0, links: 0, before: 4.9 * GB, after: 8.4 * GB, freed: 0 };
    case 'history_list':
      return { entries: [{ id: 'mock-1.vts', started: now - 3 * 86400, mode: 'walk', denied: 3 }, { id: 'mock-2.vts', started: now - 31 * 86400, mode: 'walk', denied: 3 }], bytes: 6.4 * MB };
    case 'grew_select':
      return { base: { id: a.id, started: now - 3 * 86400, mode: 'walk', denied: 3 }, old: oldOf(0), new: alloc[0] };
    case 'grew_rows': {
      const rows = live(a.id)
        .map((c) => ({ id: c, name: N[c].name, dir: N[c].dir, old: oldOf(c), new: alloc[c] }))
        .map((r) => ({ ...r, delta: r.new - (r.old ?? 0) }))
        .filter((r) => r.delta !== 0)
        .sort((x, y) => y.delta - x.delta);
      if (a.id === 0) rows.push({ id: null, name: 'OldGame', dir: true, old: 38 * GB, new: null, delta: -38 * GB });
      return { old: oldOf(a.id), new: alloc[a.id], delta: alloc[a.id] - (oldOf(a.id) ?? 0), rows: rows.slice(0, a.limit), more: Math.max(0, rows.length - a.limit), same: 4, other: null };
    }
    case 'grew_hotspots': {
      const d = [];
      subtree(a.id, (i) => N[i].dir && i !== a.id && d.push(i));
      return d
        .map((i) => ({ id: i, path: path(i).slice(path(a.id).length).replace(/^\\/, ''), here: alloc[i] - (oldOf(i) ?? 0), total: alloc[i] - (oldOf(i) ?? 0) }))
        .filter((s) => s.here > 64 * MB)
        .sort((x, y) => y.here - x.here)
        .slice(0, a.n);
    }
    case 'history_clear':
      return null;
    case 'dupes_find':
      return dupesFind(a);
    case 'dupes_cancel':
      dupes.cancel = true;
      return null;
    case 'dupes_hardlink':
      return { linked: (a.targets ?? []).map((t) => [t.id, t.path]), freed: (a.targets?.length ?? 0) * 120 * MB, skipped: [] };
    case 'cleanup_drivers':
      await sleep(3000);
      return (await invoke('cleanup_scan', { drivers: true })).items[0];
    case 'cleanup_scan':
      await sleep(600);
      return {
        elevated: false,
        packs: [
          { id: 'dev', name: 'Developer', desc: 'Package caches and tool downloads' },
          { id: 'ai', name: 'AI models', desc: 'Local model weights from Ollama, Hugging Face and LM Studio' },
          { id: 'system', name: 'System', desc: "Windows leftovers, cleaned only with Windows' own tools" },
          { id: 'windows', name: 'Windows features', desc: 'Space Windows sets aside for hibernation, updates, restore points and Linux' },
          { id: 'temp', name: 'Temp & logs', desc: 'Temporary files older than 24 hours, crash dumps, shader caches' },
          { id: 'browsers', name: 'Browsers & chat apps', desc: 'Disk caches only — never cookies, history or passwords' },
          { id: 'apps', name: 'Creative & game tools', desc: 'Preview and asset caches from Adobe, Unity, Unreal and Steam' },
        ],
        items: CLEAN.filter((c) => a?.drivers ? c[0] === 'drivers' : c[0] !== 'drivers').map(([id, pack, name, b, tier, admin, suggested]) => ({
          id,
          pack,
          name,
          what: CLEAN_TEXT[id]?.[0] ?? `Sample description of ${name}.`,
          cost: CLEAN_TEXT[id]?.[1] ?? 'Sample: the next install downloads them again.',
          how: CLEAN_TEXT[id]?.[2] ?? `Sample: empties the ${name} folder`,
          tier,
          admin,
          paths: [`C:\\Users\\alex\\AppData\\Local\\${id}`],
          bytes: b,
          files: Math.floor(b / MB),
          suggested,
          details:
            id === 'drivers'
              ? [{ label: 'dtsapo4asusext.inf 1.2.0.1', bytes: 568 * MB, note: 'oem161.inf' }, { label: 'nvhda.inf 1.3.40.14', bytes: 194 * MB, note: 'oem42.inf' }]
              : id === 'virtual-disks'
                ? [{ label: 'WSL: Ubuntu', bytes: 61 * GB, note: 'C:\\Users\\alex\\AppData\\Local\\wsl\\{a16c}\\ext4.vhdx', reclaimable: 34 * GB }, { label: 'Docker Desktop', bytes: 17 * GB, note: 'C:\\Users\\alex\\AppData\\Local\\Docker\\wsl\\disk\\docker_data.vhdx', reclaimable: 9 * GB }]
                : [],
          estimate: id === 'reserved-storage' || id === 'virtual-disks',
          guide: tier === 'guide',
          steps: id === 'virtual-disks' ? ['wsl -d Ubuntu -u root fstrim -av', "docker builder prune   (deletes Docker's build cache; images, containers and volumes stay)", 'wsl --shutdown   (quit Docker Desktop first)', 'diskpart   (as administrator; then type the lines below for each disk)', 'select vdisk file="C:\\Users\\alex\\AppData\\Local\\wsl\\{a16c}\\ext4.vhdx"', 'compact vdisk', 'exit'] : [],
        })),
      };
    case 'cleanup_plan': {
      const [arts, sug, waste] = scanned && !recent ? await Promise.all([invoke('project_artifacts'), invoke('cleanup_suggestions'), invoke('waste_lenses')]) : [[], { compress: [], online: [] }, { installers: [], archives: [] }];
      const text = (id) => CLEAN_TEXT[id]?.[1] ?? 'Sample: the next install downloads them again.';
      const step = (key, level, name, cost, path, bytes, more = {}) => ({ key, level, name, cost, path, bytes, about: false, admin: false, later: !NO_BIN && key.startsWith('file:'), overlaps: [], reaches: 0, ...more });
      const steps = [
        ...CLEAN.filter((c) => c[4] !== 'guide' && c[0] !== 'page-file' && c[3]).map(([id, , name, b, tier, admin, sugg]) => step(id, tier === 'rebuildable' && sugg ? 'safe' : 'yours', name, text(id), '', b, { admin })),
        ...arts.map((a) => step(`art:${a.id}`, a.touched < now - 90 * 86400 ? 'rebuild' : 'yours', `${a.project} · ${a.kind}`, `Run ${a.rebuild} in the project to get it back.`, a.path, a.bytes)),
        ...sug.online.map((x) => step(`online:${x.id}`, 'smaller', `${x.name} · keep in OneDrive only`, 'Files download again when you open them, so they need the internet. Windows frees the space a little later.', x.path, x.bytes, { about: true })),
        ...sug.compress.map((x) => step(`compress:${x.id}`, 'smaller', `${x.name} · compress`, 'Files stay where they are and open as before. Opening them takes a little more work.', x.path, x.bytes, { about: true, size: x.size })),
        ...[...waste.installers, ...waste.archives].map((x) => step(`file:${x.id}`, 'yours', x.name, 'Goes to the Recycle Bin. The space comes back when you empty it.', x.path, x.bytes)),
      ].filter((s) => s.bytes >= 10 * MB);
      const L = ['safe', 'rebuild', 'smaller', 'yours'];
      steps.sort((x, y) => L.indexOf(x.level) - L.indexOf(y.level) || y.bytes - x.bytes);
      let reaches = 0;
      steps.forEach((s, i) => {
        for (const b of steps.slice(0, i)) {
          if (!s.path || !b.path) continue;
          const [p, q] = [s.path.toLowerCase(), b.path.toLowerCase()];
          if (p === q || p.startsWith(q + '\\')) s.overlaps.push([b.key, s.bytes]);
          else if (q.startsWith(p + '\\')) s.overlaps.push([b.key, Math.min(s.bytes, Math.ceil((b.bytes * s.bytes) / (s.size ?? s.bytes)))]);
        }
        if (s.level !== 'yours') s.reaches = reaches += Math.max(0, s.bytes - s.overlaps.reduce((t, o) => t + o[1], 0));
      });
      return { drive: 'C:', total: 1863 * GB, free: 41 * GB, scanned: scanned && !recent, steps };
    }
    case 'project_artifacts': {
      const out = [];
      N.forEach((n, i) => {
        if (['node_modules', 'target', '.venv'].includes(n.name) && !gone.has(i)) {
          const p = N[n.parent];
          out.push({ id: i, kind: n.name, project: p.name, project_path: path(n.parent), path: path(i), bytes: alloc[i], files: fcount[i], touched: p.kids.filter((k) => k !== i).reduce((m, k) => Math.max(m, newest[k]), 0), git: true, rebuild: n.name === 'target' ? 'cargo build' : n.name === '.venv' ? 'uv sync' : 'npm install' });
        }
      });
      return out.sort((x, y) => y.bytes - x.bytes);
    }
    case 'cleanup_suggestions': {
      await sleep(200);
      const dirs = N.map((_, i) => i).filter((i) => N[i].dir && i !== 0 && !gone.has(i) && alloc[i] > 2 * GB);
      return {
        compress: dirs.slice(0, 3).map((i, k) => ({ kind: 'compress', id: i, name: N[i].name, path: path(i), bytes: Math.round(alloc[i] * 0.2), size: alloc[i], files: fcount[i], touched: now - (200 + k * 90) * 86400, note: `${(alloc[i] / GB / 2).toFixed(1)} GB of it is text, code, logs, programs or uncompressed media, which usually shrinks by about half.` })),
        online: dirs.slice(3, 5).map((i) => ({ kind: 'online', id: i, name: N[i].name, path: path(i), bytes: Math.round(alloc[i] * 0.6), size: alloc[i], files: Math.round(fcount[i] * 0.6), touched: now - 30 * 86400, note: `${Math.round(fcount[i] * 0.6)} files here haven't changed in six months. Newer files and files you set to “Always keep on this device” stay.` })),
      };
    }
    case 'cleanup_run': {
      if (cleaning) throw 'A cleanup is already running.';
      cleaning = true;
      try {
        const out = [];
        const send = (r) => {
          a.onItem.onmessage(r);
          return r;
        };
        for (const id of a.ids) {
          send({ id, state: 'running', freed: 0, deleted: 0, skipped: 0, detail: '' });
          await sleep(350);
          const c = CLEAN.find((x) => x[0] === id);
          out.push(send({ id, state: 'done', freed: c ? c[3] : 0, deleted: 120, skipped: id === 'temp-user' ? 4 : 0, detail: id === 'temp-user' ? '4 files in use, left alone' : '' }));
        }
        for (const { id: art, path: p } of a.artifacts) {
          const id = `art:${art}`;
          send({ id, state: 'running', freed: 0, deleted: 0, skipped: 0, detail: '' });
          await sleep(350);
          // The backend refuses an id that no longer maps to that path.
          if (!N[art] || gone.has(art) || path(art).toLowerCase() !== String(p).toLowerCase()) {
            out.push(send({ id, state: 'skipped', freed: 0, deleted: 0, skipped: 0, detail: 'This folder is not where the scan saw it. Left alone.' }));
            continue;
          }
          const freed = alloc[art];
          await invoke('recycle', { items: [{ id: art, path: p }] });
          out.push(send({ id, state: 'done', freed, deleted: 120, skipped: 0, detail: '' }));
        }
        for (const x of a.extras ?? []) {
          const id = `${x.kind}:${x.id}`;
          send({ id, state: 'running', freed: 0, deleted: 0, skipped: 0, detail: '' });
          await sleep(500);
          out.push(send(x.kind === 'compress' ? { id, state: 'done', freed: Math.round(alloc[x.id] * 0.18), deleted: 0, skipped: 0, detail: 'Compressed. Undo with compact /u /s in that folder. Sizes in Disk update with the next scan.' } : { id, state: 'done', freed: 0, deleted: 420, skipped: 3, detail: '420 files set to online-only. OneDrive frees the space over the next few minutes. 3 files you keep on this device left alone.' }));
        }
        return out;
      } finally {
        cleaning = false;
      }
    }
    case 'apps_list':
      await sleep(300);
      return {
        tracking: { userassist_alive: false, userassist_newest: now - 200 * 86400, note: "Windows stopped recording app launches on this PC, so 'last used' comes from file access times where they're trustworthy." },
        apps: APPS.map(([name, publisher, b, mode, method, days, conf], k) => ({
          id: `${k % 4 !== 0 ? 'HKLM64' : 'HKCU'}\\app${k}`,
          name,
          publisher,
          version: `${1 + (k % 5)}.${k}.0`,
          installed: '2024-03-1' + (k % 9),
          location: `C:\\Program Files\\${name}`,
          bytes: b,
          size_source: k % 3 ? 'scan' : 'estimate',
          kind: method,
          command: mode === 'silent' ? `"C:\\Program Files\\${name}\\uninstall.exe" /S` : `"C:\\Program Files\\${name}\\uninstall.exe"`,
          mode,
          method: mode === 'silent' ? `${method} silent switch` : "Opens the app's own uninstaller",
          machine: k % 4 !== 0,
          last_used: conf ? now - days * 86400 : 0,
          confidence: conf,
          evidence: conf ? (conf === 3 ? 'Launched from the Start menu (recorded by Windows)' : 'Last time its program file was opened') : 'No trustworthy record of use',
          icon: '',
        })),
      };
    case 'apps_uninstall':
      if (a.cancel) {
        queue.forEach((j) => j.state === 'queued' && (j.state = 'cancelled'));
        return null;
      }
      queue = a.ids.map((id) => {
        const k = +id.split('app')[1]; // ids look like HKLM64\app3 or HKCU\app4
        return { id, name: APPS[k][0], bytes: APPS[k][2], mode: APPS[k][3], method: APPS[k][4], state: 'queued', detail: '', seconds: 0 };
      });
      // Like the backend: silent first, bigger first, then per-user apps before machine-wide ones.
      queue.sort((x, y) => (x.mode !== 'silent') - (y.mode !== 'silent') || y.bytes - x.bytes);
      queue.sort((x, y) => (x.id.startsWith('HKCU\\') ? 0 : 1) - (y.id.startsWith('HKCU\\') ? 0 : 1));
      (async () => {
        for (const j of queue) {
          if (j.state !== 'queued') continue;
          j.state = 'running';
          await sleep(1400);
          const unsure = j.name === 'Steam'; // the uninstaller finished but the app is still listed
          j.state = unsure ? 'unconfirmed' : j.mode === 'needs' ? 'failed' : 'removed';
          j.detail = unsure ? 'The uninstaller finished, but Steam is still listed. It may need a restart to disappear.' : j.mode === 'needs' ? 'Cancelled in the uninstaller' : '';
          j.seconds = 1;
        }
      })();
      return null;
    case 'apps_queue_status':
      return [queue.some((j) => j.state === 'queued' || j.state === 'running'), queue.map((j) => ({ ...j }))];
    case 'perf_poll':
      return perfPoll();
    case 'perf_record':
      if (perf.rec) throw 'A recording is already running.';
      perf.rec = { started: Date.now(), want: Math.max(10, Math.min(600, a.seconds)), n: 0 };
      return null;
    case 'perf_stop_recording':
      if (perf.rec && a.keep && perf.rec.n >= 10) perf.report = perfReport(perf.rec);
      perf.rec = null;
      return null;
    case 'perf_clear_report':
      perf.report = null;
      return null;
    case 'perf_startup':
      return PERF_STARTUP;
    case 'open_settings':
      return null;
    case 'leftovers_scan':
      await sleep(500);
      return { items: LEFTOVERS.map((l) => ({ ...l })), elevated: false };
    case 'leftovers_remove': {
      await sleep(500);
      const out = { removed: [], freed: 0, failed: [], error: null };
      for (const p of a.paths) {
        const l = LEFTOVERS.find((x) => x.path.toLowerCase() === String(p).toLowerCase());
        if (!l) out.failed.push({ path: p, why: "It isn't on the leftovers list anymore. Look again first." });
        else if (!l.removable) out.failed.push({ path: p, why: "It's in ProgramData, which needs an administrator. Delete it yourself in Explorer if you're sure." });
        else {
          out.removed.push(l.path);
          out.freed += l.bytes;
        }
      }
      LEFTOVERS = LEFTOVERS.filter((l) => !out.removed.includes(l.path));
      return out;
    }
    case 'regcheck_scan':
      await sleep(400);
      return { entries: REG.map((e) => ({ ...e })), checked: 1874, assoc_capped: false, elevated: false, backup_dir: 'C:\\Users\\alex\\AppData\\Local\\VibeTree\\regbackup' };
    case 'regcheck_fix': {
      await sleep(700);
      const stamp = '20261114-101500';
      const out = a.ids.map((id, k) => {
        const e = REG.find((x) => x.id === id);
        if (!e) return { id, state: 'skipped', detail: 'The entry is no longer in the registry', backup: '' };
        if (!e.fixable) return { id, state: 'skipped', detail: 'This kind of entry is fixed in Windows Settings', backup: '' };
        return { id, state: 'done', detail: '', backup: `C:\\Users\\alex\\AppData\\Local\\VibeTree\\regbackup\\${stamp}-${e.kind}${k ? `-${k + 1}` : ''}.reg` };
      });
      REG = REG.filter((e) => !out.some((r) => r.id === e.id && r.state === 'done'));
      return out;
    }
    default:
      throw new Error(`mock: ${cmd} not implemented`);
  }
}
