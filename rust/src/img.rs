//! 影像容器與基礎運算。數值規則照 OpenCV／Pillow，才能和 Python 版比對。
#[derive(Clone, Debug)]
pub struct Img<T> {
    pub w: usize,
    pub h: usize,
    pub c: usize,
    pub d: Vec<T>,
}

pub type F = Img<f32>;
pub type B = Img<u8>;
pub const LUM: [f32; 3] = [0.2126, 0.7152, 0.0722];

impl<T: Copy + Default> Img<T> {
    pub fn new(w: usize, h: usize, c: usize) -> Self {
        Img { w, h, c, d: vec![T::default(); w * h * c] }
    }
    pub fn row(&self, y: usize) -> &[T] {
        &self.d[y * self.w * self.c..][..self.w * self.c]
    }
    pub fn map<U: Copy + Default>(&self, f: impl Fn(T) -> U) -> Img<U> {
        Img { w: self.w, h: self.h, c: self.c, d: self.d.iter().map(|&v| f(v)).collect() }
    }
    pub fn zip<S: Copy, U: Copy + Default>(&self, o: &Img<S>, f: impl Fn(T, S) -> U) -> Img<U> {
        assert_eq!(self.d.len(), o.d.len());
        Img { w: self.w, h: self.h, c: self.c, d: self.d.iter().zip(&o.d).map(|(&a, &b)| f(a, b)).collect() }
    }
    /// 切出一塊；超過下緣的列重複最後一列。
    pub fn cut(&self, x: usize, y: usize, w: usize, h: usize) -> Self {
        let w = w.min(self.w - x);
        let mut d = Vec::with_capacity(w * h * self.c);
        for k in 0..h {
            let r = (y + k).min(self.h - 1);
            d.extend_from_slice(&self.row(r)[x * self.c..][..w * self.c]);
        }
        Img { w, h, c: self.c, d }
    }
}

#[inline(always)]
pub fn to_u8(v: f32) -> u8 {
    v.round_ties_even().clamp(0.0, 255.0) as u8
}

pub trait Px: Copy + Default + PartialOrd + Send + Sync {
    const FLOAT: bool;
    fn f(self) -> f32;
    fn from_f(v: f32) -> Self;
    fn lo(self, o: Self) -> Self;
    fn hi(self, o: Self) -> Self;
}
impl Px for u8 {
    const FLOAT: bool = false;
    #[inline(always)]
    fn f(self) -> f32 { self as f32 }
    #[inline(always)]
    fn from_f(v: f32) -> u8 { to_u8(v) }
    #[inline(always)]
    fn lo(self, o: u8) -> u8 { if self < o { self } else { o } }
    #[inline(always)]
    fn hi(self, o: u8) -> u8 { if self > o { self } else { o } }
}
impl Px for f32 {
    const FLOAT: bool = true;
    #[inline(always)]
    fn f(self) -> f32 { self }
    #[inline(always)]
    fn from_f(v: f32) -> f32 { v }
    #[inline(always)]
    fn lo(self, o: f32) -> f32 { if self < o { self } else { o } }
    #[inline(always)]
    fn hi(self, o: f32) -> f32 { if self > o { self } else { o } }
}

/// 亮度（三色加權）。
pub fn lum(a: &F) -> F {
    F { w: a.w, h: a.h, c: 1, d: a.d.chunks_exact(3).map(|p| p[0] * LUM[0] + p[1] * LUM[1] + p[2] * LUM[2]).collect() }
}
pub fn lum8(a: &B, k: [f32; 3]) -> B {
    B { w: a.w, h: a.h, c: 1, d: a.d.chunks_exact(3).map(|p| to_u8(p[0] as f32 * k[0] + p[1] as f32 * k[1] + p[2] as f32 * k[2])).collect() }
}

// ---------------------------------------------------------------- 縮放
fn area_tab(src: usize, dst: usize) -> Vec<(usize, usize, f32)> {
    let scale = src as f64 / dst as f64;
    let mut t = vec![];
    for dx in 0..dst {
        let a = dx as f64 * scale;
        let b = a + scale;
        let cell = scale.min(src as f64 - a);
        let (mut s1, mut s2) = (a.ceil() as i64, b.floor() as i64);
        s2 = s2.min(src as i64 - 1);
        s1 = s1.min(s2);
        if s1 as f64 - a > 1e-3 {
            t.push((dx, s1 as usize - 1, ((s1 as f64 - a) / cell) as f32));
        }
        for s in s1..s2 {
            t.push((dx, s as usize, (1.0 / cell) as f32));
        }
        if b - s2 as f64 > 1e-3 {
            t.push((dx, s2 as usize, ((b - s2 as f64).min(1.0).min(cell) / cell) as f32));
        }
    }
    t
}

/// INTER_AREA 縮小。
pub fn area<T: Px>(a: &Img<T>, w: usize, h: usize) -> Img<T> {
    if (a.w, a.h) == (w, h) {
        return a.clone();
    }
    let c = a.c;
    let mut o = Img::new(w, h, c);
    if a.w % w == 0 && a.h % h == 0 {
        let (kx, ky) = (a.w / w, a.h / h);
        let sc = 1.0 / (kx * ky) as f32;
        let mut acc = vec![0f32; w * c];
        for y in 0..h {
            acc.fill(0.0);
            for j in 0..ky {
                let r = a.row(y * ky + j);
                match (kx, c) {
                    (2, 3) => acc.chunks_exact_mut(3).zip(r.chunks_exact(6)).for_each(|(s, p)| {
                        for k in 0..3 { s[k] += p[k].f() + p[k + 3].f(); }
                    }),
                    (4, 3) => acc.chunks_exact_mut(3).zip(r.chunks_exact(12)).for_each(|(s, p)| {
                        for k in 0..3 { s[k] += p[k].f() + p[k + 3].f() + p[k + 6].f() + p[k + 9].f(); }
                    }),
                    _ => acc.chunks_exact_mut(c).zip(r.chunks_exact(c * kx)).for_each(|(s, p)| {
                        for q in p.chunks_exact(c) { for k in 0..c { s[k] += q[k].f(); } }
                    }),
                }
            }
            let out = &mut o.d[y * w * c..][..w * c];
            if !T::FLOAT && (kx, ky) == (2, 2) {
                for (v, &s) in out.iter_mut().zip(&acc) { *v = T::from_f(((s + 2.0) * 0.25).floor()); }
            } else {
                for (v, &s) in out.iter_mut().zip(&acc) { *v = T::from_f(s * sc); }
            }
        }
        return o;
    }
    let (tx, ty) = (area_tab(a.w, w), area_tab(a.h, h));
    let mut acc = vec![0f32; w * c];
    let mut buf = vec![0f32; w * c];
    let mut prev = 0;
    let flush = |o: &mut Img<T>, y: usize, acc: &mut Vec<f32>| {
        for (v, s) in o.d[y * w * c..][..w * c].iter_mut().zip(acc.iter_mut()) {
            *v = T::from_f(*s);
            *s = 0.0;
        }
    };
    for &(dy, sy, b) in &ty {
        if dy != prev {
            flush(&mut o, prev, &mut acc);
            prev = dy;
        }
        buf.fill(0.0);
        let r = a.row(sy);
        for &(dx, sx, k) in &tx {
            for q in 0..c { buf[dx * c + q] += r[sx * c + q].f() * k; }
        }
        for (s, &v) in acc.iter_mut().zip(&buf) { *s += v * b; }
    }
    flush(&mut o, prev, &mut acc);
    o
}

fn lin_tab(src: usize, dst: usize) -> Vec<(usize, usize, f32)> {
    let sc = src as f64 / dst as f64;
    (0..dst).map(|x| {
        let f = ((x as f64 + 0.5) * sc - 0.5) as f32;
        let i = f.floor();
        let t = f - i;
        if i < 0.0 { (0, 0, 0.0) } else if i as usize >= src - 1 { (src - 1, src - 1, 0.0) } else { (i as usize, i as usize + 1, t) }
    }).collect()
}

/// INTER_LINEAR。8 位元照 OpenCV 用 11 位元定點數。
pub fn linear<T: Px>(a: &Img<T>, w: usize, h: usize) -> Img<T> {
    if (a.w, a.h) == (w, h) {
        return a.clone();
    }
    let c = a.c;
    let (tx, ty) = (lin_tab(a.w, w), lin_tab(a.h, h));
    let mut o = Img::new(w, h, c);
    if T::FLOAT {
        let hr = |y: usize| -> Vec<f32> {
            let r = a.row(y);
            let mut v = Vec::with_capacity(w * c);
            for &(i, j, t) in &tx { for k in 0..c { v.push(r[i * c + k].f() * (1.0 - t) + r[j * c + k].f() * t); } }
            v
        };
        let mut have: Vec<(usize, Vec<f32>)> = vec![];
        for (y, &(i, j, t)) in ty.iter().enumerate() {
            have.retain(|v| v.0 == i || v.0 == j);
            for k in [i, j] { if !have.iter().any(|v| v.0 == k) { have.push((k, hr(k))); } }
            let (p, q) = (&have.iter().find(|v| v.0 == i).unwrap().1, &have.iter().find(|v| v.0 == j).unwrap().1);
            for (x, v) in o.d[y * w * c..][..w * c].iter_mut().enumerate() { *v = T::from_f(p[x] * (1.0 - t) + q[x] * t); }
        }
        return o;
    }
    let q = |t: f32| ((t * 2048.0).round_ties_even() as i32, ((1.0 - t) * 2048.0).round_ties_even() as i32);
    let hr = |y: usize| -> Vec<i32> {
        let r = a.row(y);
        let mut v = Vec::with_capacity(w * c);
        for &(i, j, t) in &tx {
            let (t1, t0) = q(t);
            for k in 0..c { v.push(r[i * c + k].f() as i32 * t0 + r[j * c + k].f() as i32 * t1); }
        }
        v
    };
    let mut have: Vec<(usize, Vec<i32>)> = vec![];
    for (y, &(i, j, t)) in ty.iter().enumerate() {
        have.retain(|v| v.0 == i || v.0 == j);
        for k in [i, j] { if !have.iter().any(|v| v.0 == k) { have.push((k, hr(k))); } }
        let (p, r) = (&have.iter().find(|v| v.0 == i).unwrap().1, &have.iter().find(|v| v.0 == j).unwrap().1);
        let (t1, t0) = q(t);
        for (x, v) in o.d[y * w * c..][..w * c].iter_mut().enumerate() {
            *v = T::from_f(((((t0 * (p[x] >> 4)) >> 16) + ((t1 * (r[x] >> 4)) >> 16) + 2) >> 2) as f32);
        }
    }
    o
}

pub fn nearest<T: Px>(a: &Img<T>, w: usize, h: usize) -> Img<T> {
    let mut o = Img::new(w, h, a.c);
    for y in 0..h {
        let r = a.row((y * a.h / h).min(a.h - 1));
        for x in 0..w {
            let s = (x * a.w / w).min(a.w - 1);
            for k in 0..a.c { o.d[(y * w + x) * a.c + k] = r[s * a.c + k]; }
        }
    }
    o
}

/// 小格網放大，一次取一列（線性或三次），4K 不必整張展開。
pub struct Up<'a> {
    a: &'a F,
    w: usize,
    k: f64,
    oy: f64,
    tap: Vec<([usize; 4], [f32; 4])>,
    rows: Vec<(usize, Vec<f32>)>,
    cubic: bool,
}

fn weights(t: f32, cubic: bool) -> [f32; 4] {
    if !cubic {
        return [0.0, 1.0 - t, t, 0.0];
    }
    const A: f32 = -0.75;
    let w0 = ((A * (t + 1.0) - 5.0 * A) * (t + 1.0) + 8.0 * A) * (t + 1.0) - 4.0 * A;
    let w1 = ((A + 2.0) * t - (A + 3.0)) * t * t + 1.0;
    let w2 = ((A + 2.0) * (1.0 - t) - (A + 3.0)) * (1.0 - t) * (1.0 - t) + 1.0;
    [w0, w1, w2, 1.0 - w0 - w1 - w2]
}

fn taps(x: f64, k: f64, n: usize, cubic: bool) -> ([usize; 4], [f32; 4]) {
    let f = ((x + 0.5) * k - 0.5) as f32;
    let i = f.floor();
    (std::array::from_fn(|j| (i as i64 - 1 + j as i64).clamp(0, n as i64 - 1) as usize), weights(f - i, cubic))
}

impl<'a> Up<'a> {
    pub fn new(a: &'a F, w: usize, cubic: bool) -> Self { Up::shifted(a, w, 0.0, cubic) }
    /// 第 0 列對到小格網往下 oy（放大後的像素）的位置。
    pub fn shifted(a: &'a F, w: usize, oy: f64, cubic: bool) -> Self {
        let k = a.w as f64 / w as f64;
        Up { a, w, k, oy, tap: (0..w).map(|x| taps(x as f64, k, a.w, cubic)).collect(), rows: vec![], cubic }
    }
    fn wide(&self, y: usize) -> Vec<f32> {
        let (r, c) = (self.a.row(y), self.a.c);
        let mut v = vec![0f32; self.w * c];
        if c == 3 {
            for (o, (i, t)) in v.chunks_exact_mut(3).zip(&self.tap) {
                for j in 0..3 { o[j] = r[i[0] * 3 + j] * t[0] + r[i[1] * 3 + j] * t[1] + r[i[2] * 3 + j] * t[2] + r[i[3] * 3 + j] * t[3]; }
            }
        } else {
            for (o, (i, t)) in v.iter_mut().zip(&self.tap) { *o = r[i[0]] * t[0] + r[i[1]] * t[1] + r[i[2]] * t[2] + r[i[3]] * t[3]; }
        }
        v
    }
    pub fn row(&mut self, y: usize, out: &mut Vec<f32>) {
        let (i, t) = taps(y as f64 + self.oy, self.k, self.a.h, self.cubic);
        let used = |j: usize| t[j] != 0.0;
        self.rows.retain(|r| i.contains(&r.0));
        for j in 0..4 {
            if used(j) && !self.rows.iter().any(|r| r.0 == i[j]) {
                let v = self.wide(i[j]);
                self.rows.push((i[j], v));
            }
        }
        out.clear();
        out.resize(self.w * self.a.c, 0.0);
        for j in 0..4 {
            if used(j) {
                let r = &self.rows.iter().find(|r| r.0 == i[j]).unwrap().1;
                for (o, &v) in out.iter_mut().zip(r) { *o += v * t[j]; }
            }
        }
    }
    pub fn all(mut self, h: usize) -> F {
        let mut o = F { w: self.w, h, c: self.a.c, d: Vec::with_capacity(self.w * h * self.a.c) };
        let mut b = vec![];
        for y in 0..h {
            self.row(y, &mut b);
            o.d.extend_from_slice(&b);
        }
        o
    }
}

/// INTER_CUBIC 任意倍率放大。
pub fn cubic(a: &F, w: usize, h: usize) -> F {
    let (tx, ty): (Vec<_>, Vec<_>) = ((0..w).map(|x| taps(x as f64, a.w as f64 / w as f64, a.w, true)).collect(), (0..h).map(|y| taps(y as f64, a.h as f64 / h as f64, a.h, true)).collect());
    let c = a.c;
    let mut m = F::new(w, a.h, c);
    for y in 0..a.h {
        let r = a.row(y);
        for (x, (i, t)) in tx.iter().enumerate() { for k in 0..c { m.d[(y * w + x) * c + k] = (0..4).map(|j| r[i[j] * c + k] * t[j]).sum(); } }
    }
    let mut o = F::new(w, h, c);
    for (y, (i, t)) in ty.iter().enumerate() {
        for j in 0..4 { for (v, &s) in o.d[y * w * c..][..w * c].iter_mut().zip(m.row(i[j])) { *v += s * t[j]; } }
    }
    o
}

// ---------------------------------------------------------------- 濾波
#[derive(Clone, Copy)]
pub enum Edge { Reflect, Reflect101 }

fn at(i: i64, n: i64, e: Edge) -> usize {
    if n == 1 { return 0; }
    let mut i = i;
    while i < 0 || i >= n {
        i = match e {
            Edge::Reflect => if i < 0 { -i - 1 } else { 2 * n - 1 - i },
            Edge::Reflect101 => if i < 0 { -i } else { 2 * n - 2 - i },
        };
    }
    i as usize
}

fn sep(a: &F, kx: &[f32], ky: &[f32], e: Edge) -> F {
    let (w, h, c) = (a.w, a.h, a.c);
    let (rx, ry) = (kx.len() / 2, ky.len() / 2);
    let mut m = F::new(w, h, c);
    let mut p = vec![0f32; (w + 2 * rx) * c];
    for y in 0..h {
        let r = a.row(y);
        p[rx * c..][..w * c].copy_from_slice(r);
        for x in (0..rx).chain(w + rx..w + 2 * rx) {
            let s = at(x as i64 - rx as i64, w as i64, e);
            for k in 0..c { p[x * c + k] = r[s * c + k]; }
        }
        let o = &mut m.d[y * w * c..][..w * c];
        for (j, &k) in kx.iter().enumerate() {
            if k != 0.0 { for (v, &s) in o.iter_mut().zip(&p[j * c..]) { *v += s * k; } }
        }
    }
    let mut o = F::new(w, h, c);
    for y in 0..h {
        let d = &mut o.d[y * w * c..][..w * c];
        for (j, &k) in ky.iter().enumerate() {
            if k != 0.0 { for (v, &s) in d.iter_mut().zip(m.row(at(y as i64 + j as i64 - ry as i64, h as i64, e))) { *v += s * k; } }
        }
    }
    o
}

fn kernel(n: usize, sigma: f64) -> Vec<f32> {
    let r = (n / 2) as f64;
    let v: Vec<f64> = (0..n).map(|i| (-(i as f64 - r).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
    let s: f64 = v.iter().sum();
    v.iter().map(|x| (x / s) as f32).collect()
}

/// GaussianBlur(a, (0, 0), sigma)，浮點。
pub fn gauss(a: &F, sigma: f64) -> F {
    let k = kernel((sigma * 8.0 + 1.0).round_ties_even() as usize | 1, sigma);
    sep(a, &k, &k, Edge::Reflect101)
}
/// 引擎自己的 blur()：半徑 4σ、鏡射邊界。
pub fn blur(a: &F, sigma: f64) -> F {
    let k = kernel(2 * (4.0 * sigma + 0.5) as usize + 1, sigma);
    sep(a, &k, &k, Edge::Reflect)
}
pub fn sobel(a: &F, scale: f32) -> (F, F) {
    let (d, s) = ([-1.0, 0.0, 1.0], [scale, 2.0 * scale, scale]);
    (sep(a, &d, &s, Edge::Reflect101), sep(a, &s, &d, Edge::Reflect101))
}

/// n × n 平均。
pub fn boxf(a: &F, n: usize) -> F {
    let (w, h, c, r) = (a.w, a.h, a.c, n / 2);
    let mut m = Img::<f64>::new(w, h, c);
    let idx: Vec<usize> = (0..w + n).map(|x| at(x as i64 - r as i64, w as i64, Edge::Reflect101)).collect();
    let mut p = vec![0f64; w + n];
    for y in 0..h {
        let row = a.row(y);
        for k in 0..c {
            for (x, v) in p.iter_mut().enumerate() { *v = row[idx[x] * c + k] as f64; }
            let mut s: f64 = p[..n].iter().sum();
            for (x, (&l, &q)) in p.iter().zip(&p[n..]).enumerate().take(w) {
                m.d[(y * w + x) * c + k] = s;
                s += q - l;
            }
        }
    }
    let mut o = F::new(w, h, c);
    let mut s = vec![0f64; w * c];
    let row = |y: i64| m.row(at(y, h as i64, Edge::Reflect101));
    for j in -(r as i64)..=r as i64 { for (v, &q) in s.iter_mut().zip(row(j)) { *v += q; } }
    let k = 1.0 / (n * n) as f64;
    for y in 0..h {
        for (v, &q) in o.d[y * w * c..][..w * c].iter_mut().zip(&s) { *v = (q * k) as f32; }
        let (p, q) = (row(y as i64 + r as i64 + 1), row(y as i64 - r as i64));
        for x in 0..w * c { s[x] += p[x] - q[x]; }
    }
    o
}

const L: usize = 32;
/// n × n 中位數（3、5、7），邊界重複。每次同時算 32 個值。
pub fn median<T: Px>(a: &Img<T>, n: usize) -> Img<T> {
    let (w, h, c, r) = (a.w, a.h, a.c, n / 2);
    let pw = (w + 2 * r) * c + L;
    let mut p = vec![T::default(); pw * (h + 2 * r)];
    for y in 0..h + 2 * r {
        let s = a.row(y.saturating_sub(r).min(h - 1));
        let d = &mut p[y * pw..][..pw];
        for x in 0..w + 2 * r {
            let q = x.saturating_sub(r).min(w - 1);
            for k in 0..c { d[x * c + k] = s[q * c + k]; }
        }
    }
    let mut o = Img::new(w, h, c);
    let nn = n * n;
    let mut v = [[T::default(); L]; 64];
    #[inline(always)]
    fn order<T: Px>(v: &mut [[T; L]; 64], i: usize, j: usize) {
        let (x, y) = (v[i], v[j]);
        for k in 0..L {
            v[i][k] = x[k].lo(y[k]);
            v[j][k] = x[k].hi(y[k]);
        }
    }
    for y in 0..h {
        let mut x = 0;
        while x < w * c {
            let get = |i: usize| -> [T; L] { p[(y + i / n) * pw + x + (i % n) * c..][..L].try_into().unwrap() };
            let mut k = nn / 2 + 2;
            for i in 0..k { v[i] = get(i); }
            let mut next = k;
            loop {
                for i in 1..k { order(&mut v, 0, i); }
                for i in 1..k - 1 { order(&mut v, i, k - 1); }
                if next == nn { break; }
                v[0] = get(next);
                next += 1;
                k -= 1;
            }
            let m = L.min(w * c - x);
            o.d[y * w * c + x..][..m].copy_from_slice(&v[1][..m]);
            x += L;
        }
    }
    o
}

// ---------------------------------------------------------------- 形態學
/// 形狀：每一列的半寬。
pub fn disk(r: usize) -> Vec<usize> {
    let q = r as f64;
    (0..=2 * r).map(|i| {
        let y = i as f64 - q;
        (q * ((q * q - y * y) / (q * q).max(1e-12)).sqrt()).round_ties_even() as usize
    }).collect()
}
pub fn square(n: usize) -> Vec<usize> {
    vec![n / 2; n]
}

fn morph<T: Px>(a: &Img<T>, shape: &[usize], big: bool) -> Img<T> {
    let (w, h, c, r) = (a.w, a.h, a.c, shape.len() / 2);
    let pick = |x: T, y: T| if big { x.hi(y) } else { x.lo(y) };
    let mut widths: Vec<usize> = shape.to_vec();
    widths.sort();
    widths.dedup();
    // 每種半寬的橫向極值：由小到大逐步擴張
    let mut wide: Vec<Img<T>> = vec![];
    let mut cur = a.clone();
    let mut have = 0;
    for &q in &widths {
        while have < q {
            let s = if have == 0 { 1 } else { (q - have).min(have) }; // 半寬 have → have + s
            let mut n = cur.clone();
            for y in 0..h {
                let (src, d) = (cur.row(y), &mut n.d[y * w * c..][..w * c]);
                let k = (s * c).min(w * c);
                for x in 0..w * c - k { d[x] = pick(d[x], src[x + k]); }
                for x in k..w * c { d[x] = pick(d[x], src[x - k]); }
                // 往外移動時，邊界內缺的部分用原圖補回
                if s > 1 {
                    let raw = a.row(y);
                    for x in (0..w.min(have + s + 1)).chain(w.saturating_sub(have + s + 1)..w) {
                        for j in 0..c {
                            let mut v = raw[x * c + j];
                            for t in x.saturating_sub(have + s)..(x + have + s + 1).min(w) { v = pick(v, raw[t * c + j]); }
                            d[x * c + j] = v;
                        }
                    }
                }
            }
            cur = n;
            have += s;
        }
        wide.push(cur.clone());
    }
    let mut o = a.clone();
    for y in 0..h {
        let d = &mut o.d[y * w * c..][..w * c];
        for (i, q) in shape.iter().enumerate() {
            let s = y as i64 + i as i64 - r as i64;
            if s < 0 || s >= h as i64 { continue; }
            let src = wide[widths.iter().position(|v| v == q).unwrap()].row(s as usize);
            for x in 0..w * c { d[x] = pick(d[x], src[x]); }
        }
    }
    o
}
pub fn dilate<T: Px>(a: &Img<T>, s: &[usize]) -> Img<T> { morph(a, s, true) }
pub fn erode<T: Px>(a: &Img<T>, s: &[usize]) -> Img<T> { morph(a, s, false) }
pub fn close<T: Px>(a: &Img<T>, s: &[usize]) -> Img<T> { erode(&dilate(a, s), s) }
pub fn open<T: Px>(a: &Img<T>, s: &[usize]) -> Img<T> { dilate(&erode(a, s), s) }

// ---------------------------------------------------------------- 連通區域
#[derive(Clone, Copy, Debug)]
pub struct Stat { pub x0: usize, pub y0: usize, pub x1: usize, pub y1: usize, pub area: usize }

/// 回傳 (標籤圖, 每塊的範圍與面積)。0 是背景。
pub fn label(m: &B, eight: bool) -> (Vec<u32>, Vec<Stat>) {
    let (w, h) = (m.w, m.h);
    let mut l = vec![0u32; w * h];
    let mut up = vec![0u32];
    fn root(up: &mut [u32], mut i: u32) -> u32 {
        while up[i as usize] != i {
            up[i as usize] = up[up[i as usize] as usize];
            i = up[i as usize];
        }
        i
    }
    for y in 0..h {
        if m.row(y).iter().all(|&v| v == 0) { continue; }
        for x in 0..w {
            let i = y * w + x;
            if m.d[i] == 0 { continue; }
            let mut s = 0u32;
            let mut join = |v: u32, up: &mut Vec<u32>| {
                if v == 0 { return; }
                let v = root(up, v);
                if s == 0 { s = v } else if s != v {
                    let (a, b) = (s.min(v), s.max(v));
                    up[b as usize] = a;
                    s = a;
                }
            };
            if x > 0 { join(l[i - 1], &mut up); }
            if y > 0 {
                join(l[i - w], &mut up);
                if eight {
                    if x > 0 { join(l[i - w - 1], &mut up); }
                    if x + 1 < w { join(l[i - w + 1], &mut up); }
                }
            }
            if s == 0 {
                s = up.len() as u32;
                up.push(s);
            }
            l[i] = s;
        }
    }
    let mut id = vec![0u32; up.len()];
    let mut n = 1;
    for i in 1..up.len() as u32 {
        let r = root(&mut up, i);
        if r == i { id[i as usize] = n; n += 1; } else { id[i as usize] = id[r as usize]; }
    }
    let mut st = vec![Stat { x0: w, y0: h, x1: 0, y1: 0, area: 0 }; n as usize];
    let mut bg = 0;
    for y in 0..h {
        for x in 0..w {
            let v = &mut l[y * w + x];
            if *v == 0 { bg += 1; continue; }
            *v = id[*v as usize];
            let s = &mut st[*v as usize];
            *s = Stat { x0: s.x0.min(x), y0: s.y0.min(y), x1: s.x1.max(x + 1), y1: s.y1.max(y + 1), area: s.area + 1 };
        }
    }
    st[0] = Stat { x0: 0, y0: 0, x1: w, y1: h, area: bg };
    (l, st)
}

// ---------------------------------------------------------------- 距離
/// 到最近的 0 的距離（5×5 遮罩近似），以及那個 0 的位置。
pub fn distance(m: &B) -> (F, Vec<u32>) {
    const P: usize = 2;
    let (w, h) = (m.w, m.h);
    let st = w + 2 * P;
    let fx = |v: f64| (v * 65536.0).round_ties_even() as u32;
    let (a, b, c) = (fx(1.0), fx(1.4), fx(2.1969));
    let far = (i32::MAX >> 2) as u32;
    let mut d = vec![far; st * (h + 2 * P)];
    let mut l = vec![0u32; d.len()];
    let s = st as isize;
    let near: [(isize, u32); 8] = [(-2 * s - 1, c), (-2 * s + 1, c), (-s - 2, c), (-s - 1, b), (-s, a), (-s + 1, b), (-s + 2, c), (-1, a)];
    for y in 0..h {
        for x in 0..w {
            let i = (y + P) * st + x + P;
            if m.d[y * w + x] == 0 {
                d[i] = 0;
                l[i] = (y * w + x) as u32;
                continue;
            }
            let (mut t, mut q) = (far, 0);
            for (o, k) in near {
                let j = (i as isize + o) as usize;
                if d[j] + k < t { t = d[j] + k; q = l[j]; }
            }
            d[i] = t;
            l[i] = q;
        }
    }
    let mut o = F::new(w, h, 1);
    let mut lab = vec![0u32; w * h];
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let i = (y + P) * st + x + P;
            let (mut t, mut q) = (d[i], l[i]);
            if t > a {
                for (r, k) in near {
                    let j = (i as isize - r) as usize;
                    if d[j] + k < t { t = d[j] + k; q = l[j]; }
                }
                d[i] = t;
                l[i] = q;
            }
            o.d[y * w + x] = t as f32 * (1.0 / 65536.0);
            lab[y * w + x] = q;
        }
    }
    (o, lab)
}

/// 反鋸齒粗線（圓頭），把 v 混進 m。座標可以是小數。
pub fn line(m: &mut B, x0: f64, y0: f64, x1: f64, y1: f64, thick: f64, v: u8) {
    let r = thick / 2.0;
    let (dx, dy) = (x1 - x0, y1 - y0);
    let n = dx * dx + dy * dy + 1e-12;
    let lo = |a: f64, b: f64| (a.min(b) - r - 1.0).floor().max(0.0) as usize;
    let hi = |a: f64, b: f64, n: usize| ((a.max(b) + r + 2.0).ceil().max(0.0) as usize).min(n);
    for y in lo(y0, y1)..hi(y0, y1, m.h) {
        for x in lo(x0, x1)..hi(x0, x1, m.w) {
            let (px, py) = (x as f64 - x0, y as f64 - y0);
            let t = ((px * dx + py * dy) / n).clamp(0.0, 1.0);
            let k = (r + 0.5 - (px - t * dx).hypot(py - t * dy)).clamp(0.0, 1.0);
            if k > 0.0 {
                let p = &mut m.d[y * m.w + x];
                *p = (*p as f64 + (v as f64 - *p as f64) * k).round() as u8;
            }
        }
    }
}

pub fn quantile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() { return f64::NAN; }
    v.sort_by(|a, b| a.total_cmp(b));
    let p = q * (v.len() - 1) as f64;
    let i = p.floor() as usize;
    v[i] + (v[(i + 1).min(v.len() - 1)] - v[i]) * (p - i as f64)
}
pub fn middle(mut v: Vec<f64>) -> f64 { quantile(&mut v, 0.5) }

// ---------------------------------------------------------------- 傅立葉
pub struct Fft { pub w: usize, pub h: usize, p: [std::sync::Arc<dyn rustfft::Fft<f32>>; 4] }
pub type C = rustfft::num_complex::Complex<f32>;

impl Fft {
    pub fn new(w: usize, h: usize) -> Fft {
        let mut q = rustfft::FftPlanner::new();
        Fft { w, h, p: [q.plan_fft_forward(w), q.plan_fft_forward(h), q.plan_fft_inverse(w), q.plan_fft_inverse(h)] }
    }
    pub fn run(&self, mut a: Vec<C>, inverse: bool) -> Vec<C> {
        let k = 2 * inverse as usize;
        let (w, h) = (self.w, self.h);
        self.p[k].process(&mut a);
        let mut t = vec![C::default(); w * h];
        const Q: usize = 16;
        for y0 in (0..h).step_by(Q) { for x in 0..w { for y in y0..(y0 + Q).min(h) { t[x * h + y] = a[y * w + x]; } } }
        self.p[k + 1].process(&mut t);
        for y0 in (0..h).step_by(Q) { for x in 0..w { for y in y0..(y0 + Q).min(h) { a[y * w + x] = t[x * h + y]; } } }
        a
    }
    /// 補 0 到 w × h 再轉換。
    pub fn real(&self, a: &F) -> Vec<C> {
        let mut v = vec![C::default(); self.w * self.h];
        for y in 0..a.h { for (o, &s) in v[y * self.w..].iter_mut().zip(a.row(y)) { o.re = s; } }
        self.run(v, false)
    }
}
