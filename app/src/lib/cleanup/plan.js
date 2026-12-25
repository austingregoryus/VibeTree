// Selection arithmetic for the planner. The order, the levels and the overlaps come from
// crates/vt-core/src/plan.rs; this mirrors its `pick` and `adds` so the page can answer at once.

/** What `step` frees on top of the other entries for which `picked(key)` is true. */
export const adds = (step, picked) => step.overlaps.reduce((b, [k, o]) => (picked(k) ? Math.max(0, b - o) : b), step.bytes);

/** Bytes freed by every step for which `picked(key)` is true. */
export const total = (steps, picked) => steps.reduce((s, x) => s + (picked(x.key) ? adds(x, picked) : 0), 0);

/** Keys that reach `goal` bytes, least regret first; all the planner may pick when they don't. */
export function pick(steps, goal) {
  const keys = [];
  let have = 0;
  for (const s of steps) {
    if (s.level === 'yours') continue;
    if (have >= goal) break;
    if (s.reaches > have) keys.push(s.key);
    have = s.reaches;
  }
  return keys;
}

/** The most the planner reaches by itself. */
export const reach = (steps) => steps.reduce((m, s) => Math.max(m, s.reaches), 0);

const GB = 1024 ** 3;
/** Round goals worth offering for `most` reachable bytes, smallest first. */
export const goals = (most) => [5, 10, 25, 50, 100, 250, 500].map((n) => n * GB).filter((g) => g < most * 0.95).slice(-3);
