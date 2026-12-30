//! 彗星星軌的運算引擎。只使用實際拍到的像素：不補幀、不補洞、不生成內容。
pub mod cache;
pub mod comet;
pub mod gui;
pub mod img;
pub mod jpeg;
pub mod movers;
pub mod npy;
pub mod photo;
pub mod pool;
pub mod preview;
pub mod seq;
pub mod sky;
pub mod store;
pub mod video;

#[global_allocator]
pub static POOL: pool::Pool = pool::Pool::new();

pub type Res<T> = Result<T, String>;
pub const CANCELLED: &str = "已取消";

/// 長工作的取消與進度。
#[derive(Clone, Copy)]
pub struct Ctl<'a> {
    pub stop: &'a std::sync::atomic::AtomicBool,
    pub tell: &'a (dyn Fn(usize, usize) + Sync),
}
static NEVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
impl Ctl<'_> {
    pub fn none() -> Ctl<'static> { Ctl { stop: &NEVER, tell: &|_, _| {} } }
    pub fn check(&self) -> Res<()> {
        if self.stop.load(std::sync::atomic::Ordering::Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
    }
    /// 平行工作用：每做完一項呼叫一次。
    pub fn step(&self, done: &std::sync::atomic::AtomicUsize, n: usize) -> Res<()> {
        (self.tell)(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, n);
        self.check()
    }
}

/// 請 Windows 不要因為程式在背景就降速（省電用的 EcoQoS，實測會慢兩三倍）。process 是 0 時指自己。
#[cfg(windows)]
pub fn full_speed(process: usize) {
    #[repr(C)]
    struct State { version: u32, control: u32, state: u32 }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> usize;
        fn SetProcessInformation(p: usize, class: i32, info: *const State, size: u32) -> i32;
    }
    let s = State { version: 1, control: 1, state: 0 };
    // SAFETY: 結構和大小照 PROCESS_POWER_THROTTLING_STATE；失敗時只是維持原樣
    unsafe { SetProcessInformation(if process == 0 { GetCurrentProcess() } else { process }, 4, &s, 12) };
}
#[cfg(not(windows))]
pub fn full_speed(_: usize) {}
