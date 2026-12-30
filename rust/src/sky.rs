//! 把天空和地景分開：會動的亮點是星空，每張都在同一位置的邊緣是地景。
use crate::img::*;
use crate::Res;
use rayon::prelude::*;

/// 1920 px 寬、整張照片高的天空遮罩，附帶離邊界的距離（天空為正）。
pub struct SkyMask { pub sky: B, pub sdf: F }

impl SkyMask {
    pub fn new(sky: B) -> SkyMask {
        let inv = sky.map(|v| (v == 0) as u8);
        let any = |m: &B| m.d.iter().any(|&v| v != 0);
        let side = |m: &B, other: &B| {
            if !any(other) { return m.map(|_| 1e4f32); }
            if !any(m) { m.map(|_| 0f32) } else { distance(m).0 }
        };
        let (d, e) = (side(&sky, &inv), side(&inv, &sky));
        let mut sdf = d.zip(&e, |a, b| if a > 0.0 { a - 0.5 } else { 0.5 - b });
        for (v, &s) in sdf.d.iter_mut().zip(&sky.d) { if s == 0 && *v > 0.0 { *v = 0.5 - *v; } }
        SkyMask { sky, sdf }
    }
    /// 內容相同就相同的代號，核對快取用（和 Python 版的 np.packbits 相同）。
    pub fn tag(&self) -> String {
        let b: Vec<u8> = self.sky.d.chunks(8).map(|c| c.iter().enumerate().fold(0, |a, (i, &v)| a | ((v != 0) as u8) << (7 - i))).collect();
        format!("{:x}", md5::compute(b))
    }
}

fn b2(a: &F, f: impl Fn(f32) -> bool) -> B { a.map(|v| f(v) as u8) }
fn and(a: &B, b: &B) -> B { a.zip(b, |x, y| (x != 0 && y != 0) as u8) }
fn not(a: &B) -> B { a.map(|v| (v == 0) as u8) }
fn mean(a: &B) -> f64 { a.d.iter().filter(|&&v| v != 0).count() as f64 / a.d.len() as f64 }

fn drop_small(m: &B, least: usize) -> B {
    let (l, st) = label(m, true);
    B { w: m.w, h: m.h, c: 1, d: l.iter().map(|&v| (v > 0 && st[v as usize].area >= least) as u8).collect() }
}

/// free 之中，和 seed 相連的部分。
fn reach(free: &B, seed: &B) -> B {
    let (l, st) = label(free, false);
    let mut ok = vec![false; st.len()];
    for (&v, &s) in l.iter().zip(&seed.d) { if s != 0 && v > 0 { ok[v as usize] = true; } }
    B { w: free.w, h: free.h, c: 1, d: l.iter().map(|&v| ok[v as usize] as u8).collect() }
}

pub fn pick(first: usize, last: usize, k: usize) -> Vec<usize> {
    let k = k.min(last - first + 1);
    let mut v: Vec<usize> = (0..k).map(|i| {
        let t = if k > 1 { first as f64 + i as f64 * ((last - first) as f64 / (k - 1) as f64) } else { first as f64 };
        t.round_ties_even() as usize
    }).collect();
    v.dedup();
    v
}

pub struct Evidence { pub med: B, pub dens: F, pub s: F, pub co: F, pub n: usize }

fn mid<T: Px>(stack: &[Img<T>]) -> Img<T> {
    let (n, k) = (stack.len(), stack.len() / 2);
    let mut o = stack[0].clone();
    o.d.par_chunks_mut(4096).enumerate().for_each(|(b, d)| {
        let mut v = vec![T::default(); n];
        for (i, x) in d.iter_mut().enumerate() {
            for (q, s) in v.iter_mut().zip(stack) { *q = s.d[b * 4096 + i]; }
            *x = *v.select_nth_unstable_by(k, |a, b| a.partial_cmp(b).unwrap()).1;
        }
    });
    o
}

/// color(i) → 1920 px 彩色；gray(i) → 一半大小的灰階。
pub fn evidence(color: &(dyn Fn(usize) -> Res<B> + Sync), gray: &(dyn Fn(usize) -> Res<B> + Sync), first: usize, last: usize) -> Res<Evidence> {
    let meds: Vec<B> = pick(first, last, 21).into_par_iter().map(color).collect::<Res<_>>()?;
    let m = mid(&meds);
    drop(meds);
    let gm = lum8(&m, LUM);
    let fixed = dilate(&gm.zip(&median(&gm, 7), |a, b| (a as i16 - b as i16).max(0) as f32), &square(3));
    let (qw, qh) = (m.w / 4, m.h / 4);
    let stars = pick(first, last, 72);
    let ns = stars.len() as f32;
    let dens = stars.into_par_iter().map(|i| -> Res<F> {
        let g = lum8(&color(i)?, LUM);
        let h = g.zip(&median(&g, 7), |a, b| a as f32 - b as f32);
        let t = boxf(&h.map(f32::abs), 41);
        let mut o = h.clone();
        for ((v, &a), &f) in o.d.iter_mut().zip(&t.d).zip(&fixed.d) { *v = (*v > (5.0 * a).max(5.0) + f) as u8 as f32; }
        Ok(area(&o, qw, qh).map(|v| v * 16.0))
    }).try_reduce_with(|a, b| Ok(a.zip(&b, |x, y| x + y))).unwrap()?.map(|v| v / ns);
    let r: Vec<(F, F)> = pick(first, last, 36).into_par_iter().map(|i| -> Res<(F, F)> {
        let y = median(&gray(i)?, 3).map(|v| (v as f32 + 6.0).ln());
        Ok(sobel(&gauss(&y, 0.8), 1.0 / 8.0))
    }).collect::<Res<_>>()?;
    let (gx, gy): (Vec<F>, Vec<F>) = r.into_iter().unzip();
    let n = gx.len() as f32;
    let (mut mag, mut ax, mut ay) = (F::new(gx[0].w, gx[0].h, 1), F::new(gx[0].w, gx[0].h, 1), F::new(gx[0].w, gx[0].h, 1));
    for (x, y) in gx.iter().zip(&gy) {
        for i in 0..mag.d.len() {
            mag.d[i] += x.d[i].hypot(y.d[i]) / n;
            ax.d[i] += x.d[i] / n;
            ay.d[i] += y.d[i] / n;
        }
    }
    let s = mid(&gx).zip(&mid(&gy), |a, b| a.hypot(b));
    let co = ax.zip(&ay, |a, b| a.hypot(b)).zip(&mag, |a, m| a / (m + 1e-4));
    Ok(Evidence { med: m, dens, s, co, n: last - first + 1 })
}

fn flood(e: &F, a: &B, b: &B) -> B {
    let (w, h) = (e.w, e.h);
    let mut lab = vec![0u8; w * h];
    for i in 0..w * h { if b.d[i] != 0 { lab[i] = 2; } if a.d[i] != 0 { lab[i] = 1; } }
    let near = |lab: &[u8], i: usize| {
        let (x, y) = (i % w, i / w);
        let mut r = (false, false);
        for v in y.saturating_sub(1)..(y + 2).min(h) { for u in x.saturating_sub(1)..(x + 2).min(w) {
            match lab[v * w + u] { 1 => r.0 = true, 2 => r.1 = true, _ => {} }
        } }
        r
    };
    for t in [0.001f32, 0.002, 0.003, 0.0045, 0.0065, 0.009, 0.013, 0.02, 0.03, 0.05, 0.08, 0.15, 9.0] {
        // 只檢查上一輪新增的旁邊，結果和整張掃描相同
        let mut todo: Vec<u32> = (0..w * h).filter(|&i| lab[i] == 0 && e.d[i] <= t && { let r = near(&lab, i); r.0 || r.1 }).map(|i| i as u32).collect();
        let mut mark = vec![false; w * h];
        for _ in 0..500 {
            if todo.is_empty() { break; }
            let set: Vec<(u32, u8)> = todo.iter().map(|&i| (i, if near(&lab, i as usize).0 { 1 } else { 2 })).collect();
            for &(i, v) in &set { lab[i as usize] = v; }
            todo.clear();
            for &(i, _) in &set {
                let (x, y) = (i as usize % w, i as usize / w);
                for v in y.saturating_sub(1)..(y + 2).min(h) { for u in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = v * w + u;
                    if lab[j] == 0 && !mark[j] && e.d[j] <= t { mark[j] = true; todo.push(j as u32); }
                } }
            }
        }
    }
    B { w, h, c: 1, d: lab.iter().map(|&v| (v == 1) as u8).collect() }
}

fn edges_only(s: &F) -> F { s.zip(&boxf(&erode(s, &disk(6)), 25), |a, b| (a - b).max(0.0)) }

fn med_where(d: &F, m: &B) -> f64 { middle(d.d.iter().zip(&m.d).filter(|v| *v.1 != 0).map(|v| *v.0 as f64).collect()) }

fn coarse(ev: &Evidence) -> (B, bool) {
    let (w, h, n) = (ev.s.w, ev.s.h, ev.n);
    let clip = |c: f32, a: f32| ((c - a) / 0.3).clamp(0.0, 1.0);
    let e = edges_only(&ev.s.zip(&ev.co, |s, c| s * clip(c, 0.35)));
    let cut = if n >= 40 { 0.022 } else { 0.04 };
    let wall = dilate(&b2(&e, |v| v > cut), &disk(1));
    let open_ = not(&wall);
    let d = linear(&gauss(&ev.dens, 1.6), w, h);
    let hot = and(&b2(&d, |v| v > 0.03), &open_);
    let (l, st) = label(&close(&hot, &disk(10)), true);
    let (mut has, mut full) = (false, 1.0);
    let mut z = B::new(w, h, 1);
    if st.len() > 1 {
        let mut k = 1;
        for i in 1..st.len() { if st[i].area > st[k].area { k = i; } }
        z.d = l.iter().map(|&v| (v as usize == k) as u8).collect();
        let a = st[k].area as f64;
        has = mean(&z) >= 0.02 && and(&wall, &z).d.iter().filter(|&&v| v != 0).count() as f64 / a < 0.15;
        full = and(&hot, &z).d.iter().filter(|&&v| v != 0).count() as f64 / a;
    }
    if !has {
        let mut seed = B::new(w, h, 1);
        seed.d[..(h / 40).max(4) * w].fill(1);
        return (drop_small(&reach(&open_, &and(&seed, &open_)), 300), has);
    }
    let rf = med_where(&d, &and(&z, &hot));
    let hi = (0.12 * rf).max(0.03);
    let mut hot = and(&b2(&d, |v| v as f64 > hi), &open_);
    if full < 0.85 { hot = and(&close(&hot, &disk(10)), &open_); }
    let (l, st) = label(&hot, false);
    if st.len() < 2 { return (B::new(w, h, 1), has); }
    let big = st[1..].iter().map(|s| s.area).max().unwrap() as f64;
    let keep: Vec<bool> = st.iter().enumerate().map(|(i, s)| i > 0 && (s.area as f64 >= 0.05 * big || (s.area >= 300 && {
        let mut v = vec![];
        for y in s.y0..s.y1 { for x in s.x0..s.x1 { if l[y * w + x] as usize == i { v.push(d.d[y * w + x] as f64); } } }
        middle(v) > 0.35 * rf
    }))).collect();
    let seed = B { w, h, c: 1, d: l.iter().map(|&v| keep[v as usize] as u8).collect() };
    let mut sky = reach(&open_, &seed);
    if n >= 40 {
        let core = open(&seed, &disk(8));
        let dist = distance(&not(&core)).0;
        let mut far = B::new(w, h, 1);
        for i in 0..w * h { far.d[i] = (sky.d[i] != 0 && dist.d[i] > 40.0 && (d.d[i] as f64) < 0.5 * hi) as u8; }
        let (l, st) = label(&drop_small(&far, 300), true);
        let weak = edges_only(&gauss(&ev.s, 1.0).zip(&ev.co, |s, c| s * clip(c, 0.2)));
        let lum: Vec<f32> = area(&ev.med, w, h).d.chunks_exact(3).map(|p| (p[0] as f32 + p[1] as f32 + p[2] as f32) / 3.0).collect();
        let mut deep = vec![false; st.len()];
        for i in 1..st.len() {
            let at: Vec<usize> = (0..w * h).filter(|&k| l[k] as usize == i).collect();
            let m = at.iter().map(|&k| lum[k] as f64).sum::<f64>() / at.len() as f64;
            deep[i] = m < 180.0 || quantile(&mut at.iter().map(|&k| weak.d[k] as f64).collect::<Vec<_>>(), 0.9) > 0.006;
        }
        if deep.iter().any(|&v| v) {
            let gone = erode(&not(&sky), &disk(3));
            let mut b = B::new(w, h, 1);
            for i in 0..w * h { b.d[i] = (deep[l[i] as usize] || gone.d[i] != 0) as u8; }
            sky = and(&sky, &flood(&weak, &and(&core, &sky), &b));
            let body = dilate(&open(&sky, &disk(14)), &disk(3));
            let mut t = B::new(w, h, 1);
            for i in 0..w * h { t.d[i] = (sky.d[i] != 0 && body.d[i] == 0 && (d.d[i] as f64) < 0.5 * rf) as u8; }
            sky = and(&sky, &not(&drop_small(&t, 60)));
        }
    }
    (drop_small(&reach(&sky, &seed), 300), has)
}

fn feature(med: &B) -> F {
    let (l5, l260) = (5f64.ln() as f32, 260f64.ln() as f32);
    let mut o = F::new(med.w, med.h, 3);
    for (p, v) in med.d.chunks_exact(3).zip(o.d.chunks_exact_mut(3)) {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let l = (r * LUM[0] + g * LUM[1] + b * LUM[2] + 5.0).ln();
        let s = r + g + b + 9.0;
        v[0] = ((l - l5) / (l260 - l5) * 255.0).clamp(0.0, 255.0);
        v[1] = (((r + 3.0) / s - 1.0 / 3.0) * 330.0 + 128.0).clamp(0.0, 255.0);
        v[2] = (((b + 3.0) / s - 1.0 / 3.0) * 330.0 + 128.0).clamp(0.0, 255.0);
    }
    o
}

fn refine(med: &B, sky: &B) -> B {
    let (w, h) = (med.w, med.h);
    let f = feature(med);
    let k = erode(&nearest(sky, w, h), &disk(1));
    if k.d.iter().all(|&v| v == 0) { return k; }
    let (qw, qh) = (w / 4, h / 4);
    let mut fk = f.clone();
    for (p, &m) in fk.d.chunks_exact_mut(3).zip(&k.d) { if m == 0 { p.fill(0.0); } }
    let (a, b) = (area(&fk, qw, qh), area(&k.map(|v| v as f32), qw, qh));
    let g = |x: &F, s: f64| gauss(x, s / 4.0);
    let (a8, a40, b8, b40) = (g(&a, 8.0), g(&a, 40.0), g(&b, 8.0), g(&b, 40.0));
    let mut m = F::new(qw, qh, 3);
    for i in 0..qw * qh { for c in 0..3 { m.d[i * 3 + c] = (a8.d[i * 3 + c] + 0.01 * a40.d[i * 3 + c]) / (b8.d[i] + 0.01 * b40.d[i] + 1e-6); } }
    let m = linear(&m, w, h);
    let s = gauss(&f, 0.7);
    let mut d = F::new(w, h, 1);
    for (i, v) in d.d.iter_mut().enumerate() {
        let t = |c: usize| (s.d[i * 3 + c] - m.d[i * 3 + c]).abs();
        *v = t(0).max(1.5 * t(1).max(t(2)));
    }
    let fg = d.zip(&dilate(&d, &disk(7)), |v, t| (v > (0.45 * t).max(7.0)) as u8);
    let (grow, rim) = (dilate(&k, &disk(9)), dilate(&k.map(|v| 1 - v), &disk(4)));
    let mut o = B::new(w, h, 1);
    for i in 0..w * h {
        let (ks, fgs) = (k.d[i] != 0, fg.d[i] != 0);
        o.d[i] = ((ks || (grow.d[i] != 0 && !fgs)) && !(ks && fgs && d.d[i] > 20.0 && rim.d[i] != 0)) as u8;
    }
    let mut o = reach(&o, &k);
    let (l, st) = label(&not(&o), true);
    for (i, t) in st.iter().enumerate().skip(1) {
        if (t.x1 - t.x0).max(t.y1 - t.y0) < 30 && t.area < 500 {
            let at: Vec<usize> = (t.y0..t.y1).flat_map(|y| (t.x0..t.x1).map(move |x| y * w + x)).filter(|&q| l[q] as usize == i).collect();
            let v = at.iter().map(|&q| (f.d[q * 3] - m.d[q * 3]) as f64).sum::<f64>() / at.len() as f64;
            if v > -6.0 { for q in at { o.d[q] = 1; } }
        }
    }
    let grd = not(&o);
    let (l, st) = label(&dilate(&grd, &disk(9)), true);
    let mut ok = vec![false; st.len()];
    for x in 0..w { ok[l[x] as usize] = true; ok[l[(h - 1) * w + x] as usize] = true; }
    for y in 0..h { ok[l[y * w] as usize] = true; ok[l[y * w + w - 1] as usize] = true; }
    for i in 0..w * h { if !ok[l[i] as usize] && grd.d[i] != 0 { o.d[i] = 1; } }
    o
}

/// 自動分離。回傳 (遮罩, 是否看得到星星)。
pub fn detect(ev: &Evidence) -> (SkyMask, bool) {
    let (sky, has) = coarse(ev);
    (SkyMask::new(refine(&ev.med, &sky)), has)
}

/// 筆刷。貼齊邊緣時，只塗到和筆尖下方相近、而且連在一起的像素。
pub struct Painter { f: F }

impl Painter {
    pub fn new(med: &B) -> Painter { Painter { f: gauss(&feature(med), 0.8) } }
    /// 塗一下；回傳改到的範圍 (x0, y0, x1, y1)。
    pub fn dab(&self, sky: &mut B, x: f64, y: f64, r: f64, value: bool, snap: bool) -> Option<[usize; 4]> {
        let r = r.max(1.0);
        let lo = |v: f64| (v - r).trunc().max(0.0) as usize;
        let hi = |v: f64, n: usize| ((v + r).trunc() + 2.0).clamp(0.0, n as f64) as usize;
        let (x0, x1, y0, y1) = (lo(x), hi(x, sky.w), lo(y), hi(y, sky.h));
        if x0 >= x1 || y0 >= y1 { return None; }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut m = B::new(w, h, 1);
        for j in 0..h { for i in 0..w { m.d[j * w + i] = (((i + x0) as f64 - x).powi(2) + ((j + y0) as f64 - y).powi(2) <= r * r) as u8; } }
        if snap && r >= 3.0 {
            let f = self.f.cut(x0, y0, w, h);
            let (cx, cy) = ((x.max(x0 as f64) as usize).min(x1 - 1) - x0, (y.max(y0 as f64) as usize).min(y1 - 1) - y0);
            let near: Vec<usize> = (cy.saturating_sub(1)..(cy + 2).min(h)).flat_map(|j| (cx.saturating_sub(1)..(cx + 2).min(w)).map(move |i| j * w + i)).collect();
            let tip: [f64; 3] = std::array::from_fn(|c| middle(near.iter().map(|&k| f.d[k * 3 + c] as f64).collect()));
            for (v, p) in m.d.iter_mut().zip(f.d.chunks_exact(3)) {
                let d = |c: usize| (p[c] as f64 - tip[c]).abs();
                if d(0).max(1.5 * d(1).max(d(2))) >= 16.0 { *v = 0; }
            }
            let mut seed = B::new(w, h, 1);
            for k in near { seed.d[k] = m.d[k]; }
            m = close(&reach(&m, &seed), &disk(1));
        }
        for j in 0..h { for i in 0..w { if m.d[j * w + i] != 0 { sky.d[(j + y0) * sky.w + i + x0] = value as u8; } } }
        Some([x0, y0, x1, y1])
    }
}
