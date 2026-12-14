//! Live-heap oracle for retention cases (the TS tests run them in a separate V8 heap with
//! `--expose-gc` and read `process.memoryUsage().heapUsed`). Every allocation of this test binary
//! goes through [`CountingAlloc`], and a retention case re-runs itself alone in a child process
//! ([`measure_in_child`]) so no other test's allocations are counted.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

static LIVE_BYTES: AtomicIsize = AtomicIsize::new(0);

/// The system allocator, counting live bytes.
pub struct CountingAlloc;

// SAFETY: every method forwards to `System` with the caller's arguments unchanged; the counter
// only observes sizes.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::alloc`'s contract.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::alloc_zeroed`'s contract.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged; `ptr` came from this allocator with `layout`.
        unsafe { System.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size() as isize, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::realloc`'s contract.
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            LIVE_BYTES.fetch_add(new_size as isize - layout.size() as isize, Ordering::Relaxed);
        }
        next
    }
}

/// Bytes currently allocated by this process (`process.memoryUsage().heapUsed`).
pub fn live_bytes() -> isize {
    LIVE_BYTES.load(Ordering::Relaxed)
}

const PROBE_ENV: &str = "AIDEN_ACP_HEAP_PROBE";
const MARKER: &str = "AIDEN_HEAP_PROBE_RESULT ";

/// Whether this process is the isolated child of [`measure_in_child`].
pub fn is_probe_child() -> bool {
    aiden_core::EnvSnapshot::capture_all().get(PROBE_ENV).is_some()
}

/// Child side: print the measured JSON for the parent.
pub fn report(result: &serde_json::Value) {
    println!("\n{MARKER}{result}");
}

/// Parent side: re-run the test `name` (module path, e.g. `activity::case`) alone in a fresh
/// process of this test binary and return what it reported.
pub fn measure_in_child(name: &str) -> serde_json::Value {
    let exe = std::env::current_exe().expect("current_exe");
    let out = std::process::Command::new(exe)
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(PROBE_ENV, "1")
        // The child reuses the fake agent this process already built.
        .env(crate::support::FAKE_AGENT_BIN_ENV, crate::support::fake_acp_agent_bin())
        .output()
        .expect("spawn heap probe");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "heap probe failed: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    let line = stdout.lines().find_map(|line| line.strip_prefix(MARKER)).expect("heap probe printed its result");
    serde_json::from_str(line).expect("heap probe JSON")
}
