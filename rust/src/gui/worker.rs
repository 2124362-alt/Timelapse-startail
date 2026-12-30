//! 背景執行緒：預覽（永遠只做最新的一個請求）和長工作（開啟、找飛機、輸出）。
use crate::comet::Params;
use crate::img::B;
use crate::movers::Lanes;
use crate::preview::{key, Key, Preview};
use crate::seq::Sequence;
use crate::sky::SkyMask;
use crate::{Ctl, Res, CANCELLED};
use egui::Context;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub enum Msg {
    Image { img: B, i: usize, play: bool },
    Busy(String, usize, usize),
    Idle(u64), // 第幾號請求做完了
    Ended,
    PreviewError(String),
    Progress(String, usize, usize),
    Done(Res<super::Out>),
    Nvenc(bool),
}

#[derive(Clone)]
pub struct Post { pub tx: Sender<Msg>, pub ctx: Arc<OnceLock<Context>> }
impl Post {
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        if let Some(c) = self.ctx.get() { c.request_repaint(); }
    }
}

#[derive(Clone)]
pub struct View { pub q: Arc<Sequence>, pub p: Params, pub sky: Arc<SkyMask>, pub planes: Option<Arc<Lanes>> }
pub enum Req { Stop, Release, Source(View, usize), Still(View, usize), Play(View, usize, f64), Quit }

type Desk = (Option<(u64, Req)>, Arc<AtomicBool>);
pub struct PreviewThread { count: std::cell::Cell<u64>, desk: Arc<(Mutex<Desk>, Condvar)>, join: Option<std::thread::JoinHandle<()>> }

impl PreviewThread {
    pub fn new(post: Post) -> Self {
        let desk: Arc<(Mutex<Desk>, Condvar)> = Default::default();
        let d = desk.clone();
        let join = std::thread::spawn(move || run(d, post));
        PreviewThread { count: Default::default(), desk, join: Some(join) }
    }
    /// 最新一個請求的編號。舊請求的「做完了」可能晚到，要靠它分辨。
    pub fn latest(&self) -> u64 { self.count.get() }
    /// 新的請求會中斷舊的。
    pub fn ask(&self, r: Req) {
        self.count.set(self.count.get() + 1);
        let mut d = self.desk.0.lock().unwrap();
        d.0 = Some((self.count.get(), r));
        d.1.store(true, Relaxed);
        self.desk.1.notify_one();
    }
}
impl Drop for PreviewThread {
    fn drop(&mut self) {
        self.ask(Req::Quit);
        if let Some(j) = self.join.take() { let _ = j.join(); }
    }
}

struct Hold { v: Option<(Key, View, Preview)>, shown: Option<usize> }

fn run(desk: Arc<(Mutex<Desk>, Condvar)>, post: Post) {
    let mut h = Hold { v: None, shown: None };
    loop {
        let ((no, r), stop) = {
            let mut d = desk.0.lock().unwrap();
            while d.0.is_none() { d = desk.1.wait(d).unwrap(); }
            d.1 = Arc::new(AtomicBool::new(false));
            (d.0.take().unwrap(), d.1.clone())
        };
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match r {
            Req::Quit => Err("quit".into()),
            Req::Stop => Ok(()),
            Req::Release => { h.v = None; h.shown = None; Ok(()) }
            Req::Source(v, i) => source(&mut h, &post, &v, i),
            Req::Still(v, i) => still(&mut h, &post, &stop, v, i, false),
            Req::Play(v, i, fps) => play(&mut h, &post, &stop, v, i, fps, no),
        })).unwrap_or_else(|_| { h.v = None; Err("內部錯誤，請再試一次".into()) });
        match done {
            Err(e) if e == "quit" => return,
            Err(e) if e == CANCELLED => {}
            Err(e) => post.send(Msg::PreviewError(e)),
            Ok(()) => if desk.0.lock().unwrap().0.is_none() { post.send(Msg::Idle(no)) },
        }
    }
}

fn source(h: &mut Hold, post: &Post, v: &View, i: usize) -> Res<()> {
    let g = crate::photo::Geometry::new(v.q.src, &v.p.aspect, v.p.crop, v.p.cropx);
    post.send(Msg::Image { img: v.q.color(i, &g, false)?, i, play: false });
    h.shown = None;
    Ok(())
}

fn still(h: &mut Hold, post: &Post, stop: &AtomicBool, v: View, i: usize, deep: bool) -> Res<()> {
    if i < v.p.start || i > v.p.end { return source(h, post, &v, i); }
    if h.shown != Some(i) { source(h, post, &v, i)?; }      // 換張時先給原圖，尾巴算好再換上
    let k = key(&v.q, &v.p, &v.sky, &v.planes);
    if h.v.as_ref().is_none_or(|x| x.0 != k) {
        h.v = None;
        if v.p.deflicker != "off" { post.send(Msg::Busy("計算天空去閃".into(), 0, 0)); }
        let n = Preview::new(&v.q, &v.p, &v.sky, v.planes.clone(), Ctl { stop, tell: &|_, _| {} })?;
        h.v = Some((k, v.clone(), n));                      // 留著 View，Key 裡的指標才不會被別人重複使用
    }
    let c = &mut h.v.as_mut().unwrap().2;
    c.set(&v.p);
    let t = Instant::now();
    let tell = |k: usize, n: usize| if t.elapsed().as_millis() > 400 { post.send(Msg::Busy("計算彗星尾巴".into(), k, n)); };
    let img = c.frame(i, deep, Ctl { stop, tell: &tell })?;
    post.send(Msg::Image { img, i, play: false });
    h.shown = Some(i);
    Ok(())
}

fn play(h: &mut Hold, post: &Post, stop: &AtomicBool, v: View, i: usize, fps: f64, no: u64) -> Res<()> {
    let i = if i < v.p.start || i >= v.p.end { v.p.start } else { i };
    let (end, hold) = (v.p.end, v.p.hold);
    still(h, post, stop, v, i, true)?;
    post.send(Msg::Idle(no));
    h.shown = None;
    let ctl = Ctl { stop, tell: &|_, _| {} };
    let gap = Duration::from_secs_f64(1.0 / fps);
    let wait = |until: Instant| -> Res<()> {
        loop {
            ctl.check()?;
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() { return Ok(()); }
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
    };
    let mut due = Instant::now();
    h.v.as_mut().unwrap().2.play(i + 1, end, ctl, |j, img| {
        post.send(Msg::Image { img, i: j, play: true });
        due = (due + gap).max(Instant::now().checked_sub(Duration::from_millis(100)).unwrap_or(due));
        wait(due)
    })?;
    wait(Instant::now() + gap.mul_f64(hold as f64))?;        // 最後定格
    post.send(Msg::Ended);
    Ok(())
}

/// 給長工作用的回報：每個階段有自己的文字。
pub struct Tell<'a> { pub post: &'a Post, pub stop: &'a AtomicBool, pub head: String }
impl Tell<'_> {
    pub fn stage<R>(&self, text: &str, eta: bool, f: impl FnOnce(Ctl) -> Res<R>) -> Res<R> {
        let (t, last) = (Instant::now(), Mutex::new(None::<Instant>));
        let say = |s: String, k, n| self.post.send(Msg::Progress(format!("{}{s}", self.head), k, n));
        say(text.into(), 0, 0);
        let tell = |k: usize, n: usize| {
            let mut l = last.lock().unwrap();
            if k < n && l.is_some_and(|l| l.elapsed().as_millis() < 60) { return; }
            *l = Some(Instant::now());
            let left = t.elapsed().as_secs_f64() / k.max(1) as f64 * (n - k) as f64;
            say(if eta && k > 8 { format!("{text}（約剩 {}）", super::duration(left)) } else { text.into() }, k, n);
        };
        let ctl = Ctl { stop: self.stop, tell: &tell };
        ctl.check()?;
        f(ctl)
    }
}

pub struct Task { pub stop: Arc<AtomicBool>, join: Option<std::thread::JoinHandle<()>> }
impl Task {
    pub fn new(post: Post, f: impl FnOnce(&Tell) -> Res<super::Out> + Send + 'static) -> Task {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let join = std::thread::spawn(move || {
            awake(true);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&Tell { post: &post, stop: &s, head: String::new() })));
            awake(false);
            post.send(Msg::Done(r.unwrap_or_else(|_| Err("內部錯誤，可能是記憶體不足。請關掉其他程式後再試一次。".into()))));
        });
        Task { stop, join: Some(join) }
    }
    pub fn cancel(&self) { self.stop.store(true, Relaxed); }
}
impl Drop for Task { fn drop(&mut self) { self.cancel(); if let Some(j) = self.join.take() { let _ = j.join(); } } }

/// 工作期間不讓電腦睡眠。
fn awake(on: bool) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" { fn SetThreadExecutionState(f: u32) -> u32; }
        // SAFETY: 只設定旗標
        unsafe { SetThreadExecutionState(if on { 0x8000_0001 } else { 0x8000_0000 }) };
    }
    #[cfg(not(windows))]
    let _ = on;
}
