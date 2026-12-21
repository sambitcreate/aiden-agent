//! Platform-scoped process allocator tuning and purge hooks (`W4-4`).
//!
//! - **macOS:** Strictly keeps `std::alloc::System` (`libmalloc` / `xzone_malloc`) and NEVER
//!   invokes manual `malloc_zone_pressure_relief` (measured harmful for Metal zones).
//! - **Linux (glibc):** Caps glibc arenas via `mallopt(M_ARENA_MAX, 4)` at process startup before
//!   worker threads spawn, and calls `malloc_trim(0)` on `Maintenance` / `FullRest` reclaim
//!   (complementing Rune's `.trim_c_heap_at_rest(true)`).
//!
//! ### Future `mimalloc` crate enablement (requires Orchestrator `Cargo.lock` approval)
//! Once `Cargo.lock` updates are authorized for Wave 4/5:
//! 1. Add `[target.'cfg(target_os = "linux")'.dependencies]` in `rust/apps/aiden-desktop/Cargo.toml`:
//!    `mimalloc = { version = "0.1", default-features = false }` (or workspace-pinned entry).
//! 2. Register `#[cfg(target_os = "linux")] #[global_allocator] static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;`
//!    in `rust/apps/aiden-desktop/src/main.rs`.
//! 3. Keep `mi_option_page_reclaim_on_free = 0` (avoiding `+42-50 MiB` WS regression) and invoke
//!    `mi_collect(true)` inside [`purge_linux_allocator`].

/// Active process allocator strategy selected for the current target OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocatorKind {
    /// macOS system `libmalloc` / `xzone_malloc` (`std::alloc::System`, zero manual pressure relief).
    SystemMacOs,
    /// Linux glibc allocator with startup `mallopt(M_ARENA_MAX, 4)` + rest `malloc_trim(0)`.
    GlibcArenaCapped,
    /// Non-macOS, non-glibc target using `std::alloc::System`.
    SystemOther,
}

/// glibc `M_ARENA_MAX` parameter constant (`<malloc.h>`).
pub const GLIBC_M_ARENA_MAX: i32 = -8;
/// Arena cap applied on Linux glibc before worker threads spawn (prevents 32+ per-thread arenas).
pub const LINUX_ARENA_LIMIT: i32 = 4;

/// Returns the allocator strategy active on the current compilation target.
#[must_use]
pub const fn active_allocator_kind() -> AllocatorKind {
    #[cfg(target_os = "macos")]
    {
        AllocatorKind::SystemMacOs
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        AllocatorKind::GlibcArenaCapped
    }
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    {
        AllocatorKind::SystemOther
    }
}

/// Applies Linux startup allocator tuning (`mallopt(M_ARENA_MAX, 4)`) before worker threads spawn.
///
/// Strictly a no-op returning `false` on macOS (which stays on `std::alloc::System`).
pub fn configure_process_allocator_at_startup() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        #[allow(unsafe_code, reason = "glibc mallopt(M_ARENA_MAX, 4) C ABI has no safe Rust wrapper")]
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        // SAFETY: `mallopt` is a standard thread-safe glibc allocator parameter setter called
        // at process startup with valid integer constants (`M_ARENA_MAX = -8`, `value = 4`).
        #[allow(unsafe_code, reason = "glibc mallopt(M_ARENA_MAX, 4) C ABI has no safe Rust wrapper")]
        let ok = unsafe { mallopt(GLIBC_M_ARENA_MAX, LINUX_ARENA_LIMIT) };
        ok != 0
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

/// Purges free heap pages back to the OS on Linux (`malloc_trim(0)`, or `mi_collect(true)` once
/// `mimalloc` is added to `Cargo.lock`).
///
/// Strictly a no-op returning `false` on macOS — manual `malloc_zone_pressure_relief` is banned.
pub fn purge_linux_allocator() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        #[allow(unsafe_code, reason = "glibc malloc_trim(0) C ABI has no safe Rust wrapper")]
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: `malloc_trim(0)` is a standard glibc allocator call taking only a `usize` pad.
        #[allow(unsafe_code, reason = "glibc malloc_trim(0) C ABI has no safe Rust wrapper")]
        let freed = unsafe { malloc_trim(0) };
        freed != 0
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{AllocatorKind, active_allocator_kind, configure_process_allocator_at_startup, purge_linux_allocator};

    #[test]
    fn macos_keeps_system_allocator_and_skips_linux_purge() {
        #[cfg(target_os = "macos")]
        {
            assert_eq!(active_allocator_kind(), AllocatorKind::SystemMacOs);
            assert!(!configure_process_allocator_at_startup());
            assert!(!purge_linux_allocator());
        }
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            assert_eq!(active_allocator_kind(), AllocatorKind::GlibcArenaCapped);
            let _ = configure_process_allocator_at_startup();
            let _ = purge_linux_allocator();
        }
    }
}
