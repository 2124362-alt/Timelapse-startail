//! 把解碼與縮放的結果存成 .npy：load 照片.jpg 輸出資料夾 最小寬度 寬 高 x0 y0 x1 y1
use comet_engine::{npy, photo};
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a[i].parse::<f64>().unwrap();
    let m = photo::open(&a[0], if n(2) > 0.0 { Some(n(2) as usize) } else { None }).unwrap();
    npy::write(&format!("{}/dec.npy", a[1]), &[m.h, m.w, 3], &m.d).unwrap();
    let (w, h) = (n(3) as usize, n(4) as usize);
    let o = photo::lanczos(&m, w, h, [n(5) as f32, n(6) as f32, n(7) as f32, n(8) as f32]);
    npy::write(&format!("{}/res.npy", a[1]), &[h, w, 3], &o.d).unwrap();
}
