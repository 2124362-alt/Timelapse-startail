//! 單執行緒量測基礎運算：cargo run --release --example bench -- 照片.jpg
use comet_engine::{img::*, jpeg, photo};
use std::time::Instant;
fn t<R>(n: &str, k: u32, mut f: impl FnMut() -> R) -> R {
    let mut r = f();
    let s = Instant::now();
    for _ in 0..k { r = f(); }
    println!("{n:24} {:8.1} ms", s.elapsed().as_secs_f64() * 1000.0 / k as f64);
    r
}
fn main() {
    comet_engine::full_speed(0);
    let p = std::env::args().nth(1).unwrap();
    let raw = std::fs::read(&p).unwrap();
    let a = t("decode full", 2, || jpeg::decode(&raw, 1, jpeg::Out::Rgb).unwrap());
    let q = t("decode 1/4", 2, || jpeg::decode(&raw, 4, jpeg::Out::Rgb).unwrap());
    let g = photo::Geometry::new((a.w, a.h), "orig", 0.5, 0.5);
    let bx = [0f32, 0., a.w as f32, a.h as f32];
    let k4 = t("lanczos 4K", 2, || photo::lanczos(&a, 3840, 2560, bx));
    let s = t("lanczos 1920", 3, || photo::lanczos(&q, 1920, 1280, [0., 0., q.w as f32, q.h as f32]));
    let j = t("encode", 3, || jpeg::encode(&s, 93));
    t("decode preview", 3, || jpeg::decode(&j, 1, jpeg::Out::Rgb).unwrap());
    t("decode preview gray/2", 3, || jpeg::decode(&j, 2, jpeg::Out::Gray).unwrap());
    let y = t("lum8", 3, || lum8(&s, LUM));
    let f = y.map(|v| v as f32);
    t("median7 u8", 3, || median(&y, 7));
    t("median5 u8", 3, || median(&y, 5));
    t("median3 u8", 3, || median(&y, 3));
    t("box41", 3, || boxf(&f, 41));
    t("gauss .8", 3, || gauss(&f, 0.8));
    t("sobel", 3, || sobel(&f, 1.0));
    t("dilate 5x5 u8", 3, || dilate(&y, &square(5)));
    t("dilate 9x9 u8", 3, || dilate(&y, &square(9)));
    t("dilate disk7 f32", 3, || dilate(&f, &disk(7)));
    let m = y.map(|v| (v > 60) as u8);
    t("label", 3, || label(&m, true).1.len());
    t("distance", 3, || distance(&m).0);
    t("area 4x", 3, || area(&s, 480, 320));
    t("area 2x 4K", 3, || area(&k4, 1920, 1280));
    let sm = area(&y, 480, 320);
    t("linear 4x up u8", 3, || linear(&sm, 1920, 1280));
    let ff = Fft::new(960, 640);
    let h = area(&f, 960, 640);
    t("fft 960x640", 3, || ff.real(&h));
    let small = area(&s.map(|v| v as f32), 480, 320);
    t("Up linear 4K", 2, || Up::new(&small, 3840, false).all(2560));
    t("Up cubic 4K", 2, || Up::new(&small, 3840, true).all(2560));
    let _ = g;
}
