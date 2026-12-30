//! Run with --memory separately from timing. See BENCHMARK.md.
use mud::{
    Engine, Fact,
    Scalar::{Int, Text},
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::time::Instant;

const BATCH: i64 = 10_000;
const ROUNDS: i64 = 5;
const BATCHES: i64 = 10;

// Requested heap bytes since the start of this single-threaded workload.
// This separates retained engine allocations from allocator caching in RSS.
struct Heap;
static TRACK: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn account(delta: isize) {
    if TRACK.load(Relaxed) {
        let now = LIVE.fetch_add(delta, Relaxed) + delta;
        PEAK.fetch_max(now, Relaxed);
    }
}

// SAFETY: Forward every operation to System with the original pointer and
// layout. Count successful requests only, using allocation-free atomics.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            account(layout.size() as isize);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) };
        account(-(layout.size() as isize));
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = unsafe { System.realloc(p, layout, size) };
        if !new.is_null() {
            account(size as isize - layout.size() as isize);
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Heap = Heap;

fn main() {
    let tail = std::env::args().any(|a| a == "--tail");
    let memory = std::env::args().any(|a| a == "--memory");
    println!("tail={tail} memory={memory}");
    TRACK.store(memory, Relaxed);
    let mut e = Engine::default();
    e.subscribe(vec![]).unwrap();
    for name in ["Watch", "Out"] {
        e.create_index(name, vec![0, 1]).unwrap();
    }
    e.execute("Out(t,x,v) :- Watch(t,x,v), Allowed(t)").unwrap();
    let watch = |x, tag: String| Fact("Watch".into(), vec![Int(x % 32), Int(x), Text(tag)]);
    let mut facts: Vec<_> = (0..BATCH).map(|i| watch(i, "stable".into())).collect();
    facts.extend((0..32).map(|i| Fact("Allowed".into(), vec![Int(i)])));
    e.apply_facts(facts, vec![]).unwrap();

    for round in 0..ROUNDS {
        // Place one survivor before or after the churn. Only its dictionary
        // position differs between runs. It forces both indexed tables to move
        // in the default case.
        let survivor = || vec![watch(round, format!("keep-{round}"))];
        if tail {
            e.apply_facts(survivor(), vec![]).unwrap();
        }
        for batch in 0..BATCHES {
            let base = (round * BATCHES + batch) * BATCH;
            let transient = || {
                (base..base + BATCH)
                    .map(|i| Fact("Temp".into(), vec![Text(format!("{i:064}"))]))
                    .collect()
            };
            e.apply_facts(transient(), vec![]).unwrap();
            e.apply_facts(vec![], transient()).unwrap();
        }
        if !tail {
            e.apply_facts(survivor(), vec![]).unwrap();
        }
        let before = LIVE.load(Relaxed);
        PEAK.store(before, Relaxed);
        let start = Instant::now();
        let result = e.compact().unwrap();
        let elapsed = start.elapsed().as_micros();
        let after = LIVE.load(Relaxed);
        let peak = PEAK.load(Relaxed);
        assert_eq!(result.reclaimed(), (BATCHES * BATCH) as usize);
        assert_eq!(result.symbols_after, (BATCH + 2 + round) as usize);
        assert!(e.contains("Out", &survivor()[0].1).unwrap());
        assert_eq!(
            e.execute("tables Out").unwrap()["tables"][0]["count"],
            BATCH + 1 + round
        );
        print!(
            "round={} symbols={} -> {}",
            round + 1,
            result.symbols_before,
            result.symbols_after
        );
        if memory {
            println!(" heap_bytes={before} peak_bytes={peak} after_bytes={after}");
        } else {
            println!(" pause_us={elapsed}");
        }
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(peak) = status.lines().find_map(|line| line.strip_prefix("VmHWM:")) {
            println!("process_peak={}", peak.trim());
        }
    }
}
