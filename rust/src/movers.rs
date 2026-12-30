//! 找出飛機和衛星，保留流星：沿同一方向連續出現在好幾張的是飛機；只出現在一張的完全不碰。
use crate::img::*;
use std::collections::{HashMap, HashSet};

const MAX_PER_FRAME: usize = 120;
const NEAR: usize = 2;

/// (x0, y0, x1, y1, 半寬)。半寬是負的：穿過飛機線的流星，要保留。
pub type Seg = [f64; 5];
pub type Lanes = HashMap<usize, Vec<Seg>>;

#[derive(Clone, Copy)]
pub struct Spot { x: f64, y: f64, ux: f64, uy: f64, half: f64, wide: f64 }
type Pixels = Vec<Vec<(f64, f64)>>;

/// 只留小亮點和細線；第二張是往外擴過的，給相鄰兩張抵消用。
pub fn points(g: &B) -> (B, B) {
    let base = median(&area(g, g.w / 4, g.h / 4), 5);
    let p = g.zip(&linear(&base, g.w, g.h), |a, b| a.saturating_sub(b));
    let d = dilate(&p, &square(2 * NEAR + 1));
    (p, d)
}

/// prev、next 是相鄰兩張擴張過的亮點。
pub fn spots(prev: Option<&B>, cur: &B, next: Option<&B>, sky: &B) -> (Vec<Spot>, Pixels) {
    let w = cur.w;
    let mut d = cur.clone();
    match (prev, next) {
        (Some(a), Some(b)) => for ((v, &x), &y) in d.d.iter_mut().zip(&a.d).zip(&b.d) { *v = v.saturating_sub(x.max(y)); },
        (Some(a), None) | (None, Some(a)) => for (v, &x) in d.d.iter_mut().zip(&a.d) { *v = v.saturating_sub(x); },
        _ => {}
    }
    let (mut n, mut s, mut s2, mut k) = (0f64, 0f64, 0f64, 0usize);
    for (&v, &m) in d.d.iter().zip(&sky.d) {
        if m != 0 {
            if k % 7 == 0 { n += 1.0; s += v as f64; s2 += (v as f64).powi(2); }
            k += 1;
        }
    }
    let noise = if n > 0.0 { (s2 / n - (s / n).powi(2)).max(0.0).sqrt() } else { 1.0 };
    let lim = (4.0 * noise).max(6.0);
    let m = d.zip(sky, |v, s| (v as f64 > lim && s != 0) as u8);
    let (l, st) = label(&dilate(&m, &square(9)), true);
    let mut px: Vec<Vec<(f64, f64, f64)>> = vec![vec![]; st.len()];
    for (i, &v) in m.d.iter().enumerate() { if v != 0 { px[l[i] as usize].push(((i % w) as f64, (i / w) as f64, d.d[i] as f64)); } }
    let mut o: Vec<(f64, Spot, usize)> = vec![];
    for (i, p) in px.iter().enumerate().skip(1) {
        if p.len() < 4 { continue; }
        let t = p.iter().map(|v| v.2).sum::<f64>() + 1e-9;
        let (x, y) = (p.iter().map(|v| v.0 * v.2).sum::<f64>() / t, p.iter().map(|v| v.1 * v.2).sum::<f64>() / t);
        let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
        for v in p { let (dx, dy) = (v.0 - x, v.1 - y); a += v.2 * dx * dx; b += v.2 * dy * dy; c += v.2 * dx * dy; }
        let (uy, ux) = (0.5 * (2.0 * c / t).atan2(a / t - b / t)).sin_cos();
        let (mut half, mut wide) = (0f64, 0f64);
        for v in p { let (dx, dy) = (v.0 - x, v.1 - y); half = half.max((dx * ux + dy * uy).abs()); wide = wide.max((dy * ux - dx * uy).abs()); }
        let r = |v: f64| v as f32 as f64;
        o.push((t * (1.0 + half / 10.0), Spot { x: r(x), y: r(y), ux: r(ux), uy: r(uy), half: r(half), wide: r(wide) }, i));
    }
    o.sort_by(|a, b| b.0.total_cmp(&a.0));
    o.truncate(MAX_PER_FRAME);
    (o.iter().map(|v| v.1).collect(), o.iter().map(|v| px[v.2].iter().map(|q| (q.0, q.1)).collect()).collect())
}

fn links(a: &[Spot], b: &[Spot], gap: f64) -> Vec<(usize, usize, (f64, f64))> {
    let mut o = vec![];
    for (i, p) in a.iter().enumerate() {
        for (j, q) in b.iter().enumerate() {
            let (dx, dy) = (q.x - p.x, q.y - p.y);
            let l = dx.hypot(dy);
            let v = l / gap;
            if !(v > 5.0 && v < 900.0) { continue; }
            let (ux, uy) = (dx / (l + 1e-6), dy / (l + 1e-6));
            let ok = [p, q].iter().all(|s| {
                let size = 2.0 * s.half;
                v < size / 0.4 + 6.0 && size < 1.35 * v + 10.0 && (s.ux * uy - s.uy * ux).abs() * s.half < 2.5 + 0.05 * s.half
            });
            if ok && p.half.max(q.half) < 2.2 * p.half.min(q.half) + 5.0 { o.push((i, j, (dx / gap, dy / gap))); }
        }
    }
    o
}

type Path = Vec<(usize, usize)>;

pub fn tracks(f: &[Vec<Spot>], first: usize) -> Vec<Path> {
    struct State { at: (usize, usize), from: (usize, usize), n: usize, back: Option<usize>, v: (f64, f64) }
    let mut st: Vec<State> = vec![];
    let mut ending: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for i in 0..f.len() {
        for gap in 1..=2usize {
            if gap > i { continue; }
            let p = i - gap;
            for (a, b, v) in links(&f[p], &f[i], gap as f64) {
                let (mut n, mut back) = (2, None);
                let sp = v.0.hypot(v.1);
                for &k in ending.get(&(p, a)).map_or(&[][..], |v| v) {
                    let pv = st[k].v;
                    let along = ((v.0 - pv.0) * v.0 + (v.1 - pv.1) * v.1) / sp;
                    let across = (pv.0 * v.1 - pv.1 * v.0).abs() / sp;
                    if along.abs() < 4.0 + 0.15 * sp && across < 2.0 + 0.02 * sp && st[k].n + 1 > n { n = st[k].n + 1; back = Some(k); }
                }
                ending.entry((i, b)).or_default().push(st.len());
                st.push(State { at: (i, b), from: (p, a), n, back, v });
            }
        }
    }
    let mut order: Vec<usize> = (0..st.len()).collect();
    order.sort_by_key(|&k| std::cmp::Reverse(st[k].n));
    let mut used: HashSet<(usize, usize)> = HashSet::new();
    let mut out = vec![];
    for k in order {
        let mut path = vec![];
        let (mut q, mut last) = (Some(k), k);
        while let Some(i) = q { path.push(st[i].at); last = i; q = st[i].back; }
        path.push(st[last].from);
        path.reverse();
        path.retain(|p| !used.contains(p));
        if path.is_empty() { continue; }
        let s: Vec<Spot> = path.iter().map(|&(i, j)| f[i][j]).collect();
        let m = middle(s.iter().map(|v| v.half).collect());
        let need = if m > 12.0 { 3 } else if m > 7.0 { 4 } else { 6 };
        if path.len() == 2 && joined(&s, path[1].0 - path[0].0) {
            used.extend(&path);
            out.push(path);
            continue;
        }
        if path.len() < need || !steady(&path, &s) { continue; }
        let path = follow(f, path, &used, 1);
        let path = follow(f, path, &used, -1);
        used.extend(&path);
        out.push(path);
    }
    for p in &mut out { for v in p.iter_mut() { v.0 += first; } }
    out
}

fn follow(f: &[Vec<Spot>], mut path: Path, used: &HashSet<(usize, usize)>, way: i64) -> Path {
    if way < 0 { path.reverse(); }
    let mut miss = 0;
    let mut pts: Vec<(i64, f64, f64)> = path.iter().rev().take(4).rev().map(|&(i, j)| (i as i64, f[i][j].x, f[i][j].y)).collect();
    while miss < 3 {
        let (p, q) = (pts[pts.len().saturating_sub(4)], pts[pts.len() - 1]);
        let n = (q.0 - p.0).abs() as f64;
        let v = ((q.1 - p.1) / n, (q.2 - p.2) / n);
        let sp = v.0.hypot(v.1) + 1e-6;
        let i = q.0 + way * (miss + 1);
        if i < 0 || i >= f.len() as i64 { break; }
        let g = (miss + 1) as f64;
        let mut hit: Option<(f64, usize)> = None;
        for (k, s) in f[i as usize].iter().enumerate() {
            let r = (s.x - (q.1 + v.0 * g), s.y - (q.2 + v.1 * g));
            let (along, across) = ((r.0 * v.0 + r.1 * v.1) / sp, (r.0 * v.1 - r.1 * v.0).abs() / sp);
            let lean = (s.ux * v.1 - s.uy * v.0).abs() / sp * s.half;
            if along.abs() < 0.4 * sp + 4.0 && across < 2.5 + 0.02 * sp && lean < 3.0 + 0.05 * s.half && 2.0 * s.half < 1.4 * sp + 10.0
                && !used.contains(&(i as usize, k)) {
                let c = across * 3.0 + along.abs();
                if hit.is_none_or(|h| c < h.0) { hit = Some((c, k)); }
            }
        }
        match hit {
            None => miss += 1,
            Some((_, k)) => {
                miss = 0;
                path.push((i as usize, k));
                pts.push((i, f[i as usize][k].x, f[i as usize][k].y));
            }
        }
    }
    if way < 0 { path.reverse(); }
    path
}

fn joined(s: &[Spot], gap: usize) -> bool {
    if gap != 1 || s[0].half.min(s[1].half) < 24.0 { return false; }
    let d = (s[1].x - s[0].x, s[1].y - s[0].y);
    let v = d.0.hypot(d.1);
    let off = s.iter().map(|q| (q.ux * d.1 / v - q.uy * d.0 / v).abs() * q.half).fold(0.0, f64::max);
    let space = v - s[0].half - s[1].half;
    off < 3.0 && -0.12 * v < space && space < 0.3 * v && s[0].half.max(s[1].half) < 1.35 * s[0].half.min(s[1].half)
}

fn steady(path: &Path, s: &[Spot]) -> bool {
    let n = s.len();
    let t0 = path.iter().map(|p| p.0 as f64).sum::<f64>() / n as f64;
    let span = ((path[n - 1].0 - path[0].0) as f64).max(1.0);
    let t: Vec<f64> = path.iter().map(|p| (p.0 as f64 - t0) / span).collect();
    let k = if n >= 5 { 3 } else { 2 };
    let fit = |y: Vec<f64>| -> Vec<f64> {
        let mut a = [[0f64; 4]; 3];
        for i in 0..k {
            for j in 0..k { a[i][j] = t.iter().map(|v| v.powi((i + j) as i32)).sum(); }
            a[i][3] = t.iter().zip(&y).map(|(v, q)| v.powi(i as i32) * q).sum();
        }
        for i in 0..k {
            let p = (i..k).max_by(|&x, &y| a[x][i].abs().total_cmp(&a[y][i].abs())).unwrap();
            a.swap(i, p);
            for r in 0..k { if r != i && a[i][i] != 0.0 { let m = a[r][i] / a[i][i]; for c in i..4 { a[r][c] -= m * a[i][c]; } } }
        }
        t.iter().zip(&y).map(|(v, q)| q - (0..k).map(|i| if a[i][i] != 0.0 { a[i][3] / a[i][i] * v.powi(i as i32) } else { 0.0 }).sum::<f64>()).collect()
    };
    let (rx, ry) = (fit(s.iter().map(|v| v.x).collect()), fit(s.iter().map(|v| v.y).collect()));
    let d = (s[n - 1].x - s[0].x, s[n - 1].y - s[0].y);
    let l = d.0.hypot(d.1) + 1e-6;
    let step = l / (n - 1).max(1) as f64;
    let std = |v: Vec<f64>| { let m = v.iter().sum::<f64>() / n as f64; (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n as f64).sqrt() };
    let along = std((0..n).map(|i| (rx[i] * d.0 + ry[i] * d.1) / l).collect());
    let across = std((0..n).map(|i| (rx[i] * d.1 - ry[i] * d.0) / l).collect());
    across < 1.2 + 0.008 * step && along < 2.5 + 0.07 * step
}

fn segments(f: &[Vec<Spot>], tr: &[Path], first: usize) -> Lanes {
    let mut out: Lanes = HashMap::new();
    for p in tr {
        let s: Vec<Spot> = p.iter().map(|&(i, j)| f[i - first][j]).collect();
        let wide = middle(s.iter().map(|v| v.wide).collect()).min(6.0) + 3.5;
        for i in p[0].0..=p[p.len() - 1].0 {
            let j = p.partition_point(|v| v.0 < i).clamp(1, p.len() - 1);
            let g = (p[j].0 - p[j - 1].0) as f64;
            let v = ((s[j].x - s[j - 1].x) / g, (s[j].y - s[j - 1].y) / g);
            let t = i as f64 - p[j - 1].0 as f64;
            let (x, y) = (s[j - 1].x + v.0 * t, s[j - 1].y + v.1 * t);
            let sp = v.0.hypot(v.1) + 1e-6;
            let k = (0..p.len()).min_by_key(|&k| p[k].0.abs_diff(i)).unwrap();
            let h = (s[k].half + 3.0).max(0.55 * sp);
            let u = (v.0 / sp, v.1 / sp);
            out.entry(i).or_default().push([x - u.0 * h, y - u.1 * h, x + u.0 * h, y + u.1 * h, wide]);
        }
    }
    out
}

/// 流星穿過飛機線時，流星那一段的線段。
fn crossing(lanes: &[Seg], px: &Pixels) -> Vec<Seg> {
    let mut out = vec![];
    for q in px {
        let mut inside = vec![false; q.len()];
        let mut axes: Vec<(f64, f64)> = vec![];
        for s in lanes {
            let d = (s[2] - s[0], s[3] - s[1]);
            let l2 = d.0 * d.0 + d.1 * d.1 + 1e-9;
            let mut any = false;
            for (p, f) in q.iter().zip(&mut inside) {
                let r = (p.0 - s[0], p.1 - s[1]);
                let t = ((r.0 * d.0 + r.1 * d.1) / l2).clamp(0.0, 1.0);
                if (r.0 - t * d.0).hypot(r.1 - t * d.1) <= s[4] - 2.0 { *f = true; any = true; }
            }
            if any { axes.push((d.0 / l2.sqrt(), d.1 / l2.sqrt())); }
        }
        let r: Vec<(f64, f64)> = q.iter().zip(&inside).filter(|v| !v.1).map(|v| *v.0).collect();
        if axes.is_empty() || r.len() < 6 { continue; }
        let n = r.len() as f64;
        let c = (r.iter().map(|p| p.0).sum::<f64>() / n, r.iter().map(|p| p.1).sum::<f64>() / n);
        let (mut a, mut b, mut m) = (0.0, 0.0, 0.0);
        for p in &r { let (x, y) = (p.0 - c.0, p.1 - c.1); a += x * x; b += y * y; m += x * y; }
        let (uy, ux) = (0.5 * (2.0 * m).atan2(a - b)).sin_cos();
        let al = |p: &(f64, f64)| (p.0 - c.0) * ux + (p.1 - c.1) * uy;
        let ac = |p: &(f64, f64)| (p.1 - c.1) * ux - (p.0 - c.0) * uy;
        let span = |v: &mut dyn Iterator<Item = f64>| v.fold((f64::MAX, f64::MIN), |s, x| (s.0.min(x), s.1.max(x)));
        let e = span(&mut r.iter().map(al));
        let std = (r.iter().map(|p| ac(p).powi(2)).sum::<f64>() / n).sqrt();
        if e.1 - e.0 < 8.0 || std > 1.6 + 0.03 * (e.1 - e.0) || axes.iter().any(|x| (ux * x.0 + uy * x.1).abs() > 0.97) { continue; }
        let e = span(&mut q.iter().filter(|p| ac(p).abs() < 3.5).map(al));
        let w = quantile(&mut r.iter().map(|p| ac(p).abs()).collect::<Vec<_>>(), 0.9).min(4.0) + 1.5;
        let (l, h) = (e.0 - 3.0, e.1 + 3.0);
        out.push([c.0 + ux * l, c.1 + uy * l, c.0 + ux * h, c.1 + uy * h, -w]);
    }
    out
}

/// 攤平成 (張數, x0, y0, x1, y1, 半寬)，依張數排序。
pub fn rows(l: &Lanes) -> Vec<f64> {
    let mut k: Vec<_> = l.keys().copied().collect();
    k.sort();
    k.iter().flat_map(|i| l[i].iter().flat_map(move |s| [*i as f64, s[0], s[1], s[2], s[3], s[4]])).collect()
}

/// f：每張的 (亮塊, 像素)，從第 first 張開始。
pub fn finish(f: Vec<(Vec<Spot>, Pixels)>, first: usize) -> (Lanes, usize) {
    let (s, px): (Vec<_>, Vec<_>) = f.into_iter().unzip();
    let t = tracks(&s, first);
    let mut out = segments(&s, &t, first);
    for (i, l) in out.iter_mut() { let x = crossing(l, &px[i - first]); l.extend(x); }
    (out, t.len())
}
