//! 大塊記憶體用完先留著給下一次用。每張影像都向系統要新的記憶體，多條執行緒會互相卡住。
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

const MIN: usize = 1 << 16;
const KEEP: usize = 1536 << 20; // 最多留這麼多
const CLASSES: usize = 4 * 16;
const SLOTS: usize = 48;

struct Shelf { busy: AtomicBool, at: UnsafeCell<([usize; SLOTS], usize)> }
pub struct Pool { shelf: [Shelf; CLASSES], held: AtomicUsize }
unsafe impl Sync for Pool {}

/// 大小分級：每個 2 的次方之間再分四級。回傳 (第幾級, 實際大小)。
fn class(n: usize) -> Option<(usize, usize)> {
    if n < MIN { return None; }
    let b = (usize::BITS - 1 - (n - 1).leading_zeros()) as usize; // 2^b < n <= 2^(b+1)
    let q = (n - 1 - (1 << b)) >> (b - 2);
    let k = (b - 15) * 4 + q;
    (k < CLASSES).then(|| (k, (1usize << b) + ((q + 1) << (b - 2))))
}

impl Pool {
    #[allow(clippy::declare_interior_mutable_const)]
    pub const fn new() -> Pool {
        const S: Shelf = Shelf { busy: AtomicBool::new(false), at: UnsafeCell::new(([0; SLOTS], 0)) };
        Pool { shelf: [S; CLASSES], held: AtomicUsize::new(0) }
    }
    fn with<R>(&self, k: usize, f: impl FnOnce(&mut ([usize; SLOTS], usize)) -> R) -> R {
        let s = &self.shelf[k];
        while s.busy.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() { std::hint::spin_loop(); }
        // SAFETY: busy 保證同時只有一條執行緒進來
        let r = f(unsafe { &mut *s.at.get() });
        s.busy.store(false, Release);
        r
    }
    /// 把留著的全部還給系統。工作告一段落時呼叫。
    pub fn trim(&self) {
        for k in 0..CLASSES {
            let n = (1usize << (k / 4 + 15)) + ((k % 4 + 1) << (k / 4 + 13));
            loop {
                let p = self.take(k, n);
                if p.is_null() { break; }
                // SAFETY: 架上的每一塊都是用這個大小向系統要來的
                unsafe { System.dealloc(p, Layout::from_size_align_unchecked(n, 16)) };
            }
        }
    }
    fn take(&self, k: usize, n: usize) -> *mut u8 {
        let p = self.with(k, |s| if s.1 > 0 { s.1 -= 1; s.0[s.1] } else { 0 });
        if p != 0 { self.held.fetch_sub(n, Relaxed); }
        p as *mut u8
    }
}
impl Default for Pool { fn default() -> Self { Pool::new() } }

// SAFETY: 同一個 Layout 永遠對應同一級，系統配置與釋放用的大小一致
unsafe impl GlobalAlloc for Pool {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.align() > 16 { return System.alloc(l); }
        let Some((k, n)) = class(l.size()) else { return System.alloc(l) };
        let p = self.take(k, n);
        if p.is_null() { System.alloc(Layout::from_size_align_unchecked(n, 16)) } else { p }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if l.align() > 16 { return System.alloc_zeroed(l); }
        let Some((k, n)) = class(l.size()) else { return System.alloc_zeroed(l) };
        let p = self.take(k, n);
        if p.is_null() { return System.alloc_zeroed(Layout::from_size_align_unchecked(n, 16)); }
        p.write_bytes(0, l.size());
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if l.align() > 16 { return System.dealloc(p, l); }
        let Some((k, n)) = class(l.size()) else { return System.dealloc(p, l) };
        if self.held.fetch_add(n, Relaxed) + n <= KEEP
            && self.with(k, |s| if s.1 < SLOTS { s.0[s.1] = p as usize; s.1 += 1; true } else { false }) { return; }
        self.held.fetch_sub(n, Relaxed);
        System.dealloc(p, Layout::from_size_align_unchecked(n, 16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        for n in [MIN, MIN + 1, 70000, 81920, 81921, 100000, 1 << 20, (1 << 20) + 1, 25_000_000, 900_000_000] {
            let (k, s) = class(n).unwrap();
            assert!(s >= n && s <= n + n / 2, "{n} -> {s}");
            assert_eq!(s, (1usize << (k / 4 + 15)) + ((k % 4 + 1) << (k / 4 + 13)), "{n}");
        }
    }
}
