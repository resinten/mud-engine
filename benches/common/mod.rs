use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

struct Counter;
static COUNT: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicUsize = AtomicUsize::new(0);

fn allocation() {
    if COUNT.load(Relaxed) {
        CALLS.fetch_add(1, Relaxed);
    }
}

// SAFETY: forward the original pointer, size and layout unchanged to System.
// The counter uses atomics only and does not allocate inside allocator hooks.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocation();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        allocation();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        allocation();
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counter = Counter;

pub fn measure(label: &str, n: usize, count: bool, run: impl FnOnce()) {
    CALLS.store(0, Relaxed);
    COUNT.store(count, Relaxed);
    let start = Instant::now();
    run();
    let elapsed = start.elapsed().as_secs_f64();
    COUNT.store(false, Relaxed);
    if count {
        print!(" {label}_allocs={}", CALLS.load(Relaxed));
    } else {
        print!(" {label}_per_sec={:.0}", n as f64 / elapsed);
    }
}
