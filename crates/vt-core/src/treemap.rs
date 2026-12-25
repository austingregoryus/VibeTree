//! Squarified treemap layout, computed in Rust and shipped to the UI as packed binary.
//!
//! Directories get a header band (for their label) when there is room, nest up to
//! `max_depth` levels, and anything too small to see is folded into one "N more"
//! block per directory so the rect count stays bounded.

use crate::analyze::{age_bucket, category_of};
use crate::model::Tree;
use rayon::prelude::*;

pub const K_FILE: u8 = 0;
/// Directory drawn with a header band; its children sit below the band.
pub const K_DIR_HEADER: u8 = 1;
/// Directory too short for a header; children inset by a pixel.
pub const K_DIR_INSET: u8 = 2;
/// Directory not expanded (too small or at max depth).
pub const K_DIR_LEAF: u8 = 3;
/// Everything in a directory too small to draw individually. `id` is the directory.
pub const K_REST: u8 = 4;

#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub max_depth: u8,
    /// Smallest area, in px², laid out individually.
    pub min_area: f32,
    pub header_h: f32,
    pub header_min_w: f32,
    pub header_min_h: f32,
    pub max_rects: usize,
    pub now: i64,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { max_depth: 4, min_area: 30.0, header_h: 18.0, header_min_w: 90.0, header_min_h: 44.0, max_rects: 60_000, now: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub depth: u8,
    pub kind: u8,
    /// File category (see `analyze::Cat`). For a [`K_DIR_LEAF`], the one that takes the most
    /// space in it. 255 for other folders and when there is none.
    pub cat: u8,
    /// Age bucket (see `analyze::age_bucket`).
    pub age: u8,
}

pub fn layout(t: &Tree, root: u32, w: f32, h: f32, o: &Opts) -> Vec<Rect> {
    let mut out = Vec::new();
    if w >= 1.0 && h >= 1.0 && t.disk(root) > 0 {
        place(t, root, 0.0, 0.0, w, h, 1, o, &mut out);
    }
    // A closed folder shows the colour of what fills it.
    out.par_iter_mut().filter(|r| r.kind == K_DIR_LEAF).for_each(|r| r.cat = t.main_kind(r.id));
    out
}

#[allow(clippy::too_many_arguments)]
fn place(t: &Tree, dir: u32, x: f32, y: f32, w: f32, h: f32, depth: u8, o: &Opts, out: &mut Vec<Rect>) {
    let total = t.disk(dir) as f64;
    if total <= 0.0 {
        return;
    }
    let scale = (w as f64 * h as f64) / total;
    let mut ids: Vec<u32> = Vec::new();
    let mut areas: Vec<f32> = Vec::new();
    let mut rest = 0f64;
    let mut rest_n = 0u32;
    // The fold below and `squarify` both need largest first. Storage order is only
    // that at build time; removals since then can have reshuffled the sizes.
    for c in t.children_sorted(dir) {
        let a = t.disk(c) as f64 * scale;
        if a <= 0.0 {
            continue;
        }
        if rest_n == 0 && a >= o.min_area as f64 && out.len() + ids.len() < o.max_rects {
            let af = a as f32;
            if af > 0.0 && af.is_finite() {
                ids.push(c);
                areas.push(af);
            }
        } else {
            rest += a;
            rest_n += 1;
        }
    }
    if rest_n > 0 {
        let rf = rest as f32;
        if rf > 0.0 && rf.is_finite() {
            areas.push(rf);
        }
    }
    let rects = squarify(&areas, x, y, w, h);
    for (k, &(rx, ry, rw, rh)) in rects.iter().enumerate() {
        if k == ids.len() {
            out.push(Rect { id: dir, x: rx, y: ry, w: rw, h: rh, depth, kind: K_REST, cat: 255, age: 255 });
            continue;
        }
        let id = ids[k];
        let age = age_bucket(t.mtime(id), o.now);
        if !t.is_dir(id) {
            out.push(Rect { id, x: rx, y: ry, w: rw, h: rh, depth, kind: K_FILE, cat: category_of(t, id) as u8, age });
            continue;
        }
        let can_nest = depth < o.max_depth && t.n_kids(id) > 0 && out.len() < o.max_rects;
        let (kind, inner) = if can_nest && rw >= o.header_min_w && rh >= o.header_min_h {
            (K_DIR_HEADER, (rx + 1.0, ry + o.header_h, rw - 2.0, rh - o.header_h - 1.0))
        } else if can_nest && rw >= 10.0 && rh >= 10.0 {
            (K_DIR_INSET, (rx + 1.0, ry + 1.0, rw - 2.0, rh - 2.0))
        } else {
            (K_DIR_LEAF, (0.0, 0.0, 0.0, 0.0))
        };
        out.push(Rect { id, x: rx, y: ry, w: rw, h: rh, depth, kind, cat: 255, age });
        if kind != K_DIR_LEAF && inner.2 * inner.3 >= o.min_area {
            place(t, id, inner.0, inner.1, inner.2, inner.3, depth + 1, o, out);
        }
    }
}

/// Bruls/Huizing/van Wijk squarify. `areas` sorted largest first, summing to w·h.
pub fn squarify(areas: &[f32], mut x: f32, mut y: f32, mut w: f32, mut h: f32) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::with_capacity(areas.len());
    let n = areas.len();
    let mut i = 0;
    while i < n {
        let side = w.min(h).max(1e-6);
        let worst = |sum: f32, mx: f32, mn: f32| {
            let s2 = side * side;
            let sum2 = (sum * sum).max(1e-12);
            let denom = (s2 * mn).max(1e-12);
            (s2 * mx / sum2).max(sum2 / denom)
        };
        let mut sum = areas[i];
        let (mut mx, mut mn) = (areas[i], areas[i]);
        let mut cur = worst(sum, mx, mn);
        let mut j = i + 1;
        while j < n {
            let a = areas[j];
            let next = worst(sum + a, mx.max(a), mn.min(a));
            if next > cur {
                break;
            }
            sum += a;
            mx = mx.max(a);
            mn = mn.min(a);
            cur = next;
            j += 1;
        }
        let thick = if j == n { if w >= h { w } else { h } } else { sum / side };
        if w >= h {
            // Column on the left.
            let mut yy = y;
            for (k, &a) in areas[i..j].iter().enumerate() {
                let hh = if i + k + 1 == j { y + h - yy } else { a / thick };
                out.push((x, yy, thick, hh));
                yy += hh;
            }
            x += thick;
            w = (w - thick).max(0.0);
        } else {
            // Row along the top.
            let mut xx = x;
            for (k, &a) in areas[i..j].iter().enumerate() {
                let ww = if i + k + 1 == j { x + w - xx } else { a / thick };
                out.push((xx, y, ww, thick));
                xx += ww;
            }
            y += thick;
            h = (h - thick).max(0.0);
        }
        i = j;
    }
    out
}

/// Packs rects as 24-byte records: id u32, x y w h f32, depth u8, kind u8, cat u8, age u8.
pub fn encode(rects: &[Rect]) -> Vec<u8> {
    let mut b = Vec::with_capacity(rects.len() * 24);
    for r in rects {
        b.extend_from_slice(&r.id.to_le_bytes());
        for v in [r.x, r.y, r.w, r.h] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&[r.depth, r.kind, r.cat, r.age]);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    #[test]
    fn squarify_fills_exactly() {
        let areas = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
        let r = squarify(&areas, 0.0, 0.0, 6.0, 4.0);
        assert_eq!(r.len(), areas.len());
        let total: f32 = r.iter().map(|q| q.2 * q.3).sum();
        assert!((total - 24.0).abs() < 1e-3);
        for (q, a) in r.iter().zip(areas) {
            assert!((q.2 * q.3 - a).abs() < 1e-3, "{q:?} vs {a}");
            assert!(q.0 >= -1e-4 && q.1 >= -1e-4 && q.0 + q.2 <= 6.0001 && q.1 + q.3 <= 4.0001);
        }
    }

    #[test]
    fn closed_folders_take_the_colour_of_what_fills_them() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let films = r.push(0, &w("films"), F_DIR, 0, 0, 0);
        let sub = r.push(films, &w("sub"), F_DIR, 0, 0, 0);
        r.push(sub, &w("a.mkv"), 0, 0, 600_000, 0);
        r.push(films, &w("b.png"), 0, 0, 300_000, 0);
        r.push(films, &w("c.png"), 0, 0, 200_000, 0);
        let t = Tree::from_raw(r, ScanMeta::default());
        let o = Opts { max_depth: 1, ..Default::default() };
        for _ in 0..2 {
            let rects = layout(&t, 0, 400.0, 300.0, &o);
            assert_eq!((rects.len(), rects[0].kind, rects[0].cat), (1, K_DIR_LEAF, crate::analyze::Cat::Video as u8));
        }
        // Nothing in it takes space.
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        assert_eq!(Tree::from_raw(r, ScanMeta::default()).main_kind(0), 255);
    }

    #[test]
    fn nests_and_folds_small_items() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let d = r.push(0, &w("big"), F_DIR, 0, 0, 0);
        r.push(d, &w("a.mkv"), 0, 0, 600_000, 0);
        r.push(d, &w("b.png"), 0, 0, 300_000, 0);
        for k in 0..50 {
            r.push(0, &w(&format!("tiny{k}")), 0, 0, 10, 0);
        }
        let t = Tree::from_raw(r, ScanMeta::default());
        let rects = layout(&t, 0, 400.0, 300.0, &Opts::default());
        let big = t.find_path("C:\\big").unwrap();
        assert!(rects.iter().any(|q| q.id == big && q.kind == K_DIR_HEADER));
        assert!(rects.iter().any(|q| q.kind == K_FILE && q.cat == 0 && q.depth == 2));
        assert_eq!(rects.iter().filter(|q| q.kind == K_REST).count(), 1, "50 tiny files folded");
        assert_eq!(encode(&rects).len(), rects.len() * 24);
    }

    #[test]
    fn resorts_after_remove() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mut r = RawTree::default();
        r.push(NONE, &w("C:\\"), F_DIR, 0, 0, 0);
        let a = r.push(0, &w("a"), F_DIR, 0, 0, 0);
        r.push(a, &w("huge.bin"), 0, 0, 600_000, 0);
        r.push(a, &w("speck.txt"), 0, 0, 5, 0);
        r.push(0, &w("b.mkv"), 0, 0, 300_000, 0);
        let mut t = Tree::from_raw(r, ScanMeta::default());
        t.remove(t.find_path("C:\\a\\huge.bin").unwrap());
        // "a" is stored first but is now a speck; it must not drag b.mkv into "N more".
        let b = t.find_path("C:\\b.mkv").unwrap();
        let rects = layout(&t, 0, 400.0, 300.0, &Opts::default());
        assert!(rects.iter().any(|q| q.id == b && q.kind == K_FILE), "{rects:?}");
    }
}
