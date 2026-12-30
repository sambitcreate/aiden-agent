//! Runtime profile and paths, host platform capabilities, the flock lease, the Chromium
//! ProcessSingleton probe and claim, and `WriteAllowlist`.
//!
//! - [`runtime`] covers `resolveRuntimeProfile` (`Aiden Agent` / `Aiden Agent Dev`), Electron's
//!   appData folder, `aidenConfigDir`, and the 0700 directory bootstrap. Everything reads an
//!   injected [`aiden_core::EnvSnapshot`]; nothing here reads the process environment.
//! - [`runtime_mode`] covers `isPackagedRuntime` (`main/runtime-mode.ts`): the one answer the
//!   launch profile and the Dock badge share.
//! - [`capabilities`] covers `hostPlatformCapabilities`.
//! - [`allowlist`] covers which profile files the desktop app and `aiden-server` may write (plan 4.7).
//! - [`electron_storage`] covers a read-only look into the Electron window's `localStorage`.
//! - [`lease`] covers an exclusive `flock` on `<userData>/aiden-rust.lock` between Rust processes.
//! - [`singleton`] covers Chromium's `ProcessSingleton`, so Electron and Rust never share a profile;
//!   the verified wire format is documented there.

#![forbid(unsafe_code)]

pub mod allowlist;
pub mod capabilities;
pub mod electron_storage;
pub mod lease;
pub mod runtime;
pub mod runtime_mode;
pub mod singleton;

pub use allowlist::{AppRole, Classified, ProfileFile, WriteAllowlist, WriteGrant, classify};
pub use capabilities::{current_arch, current_host_capabilities, host_platform_capabilities};
pub use electron_storage::{ElectronLocalStorage, ElectronStorageError, electron_device_id_salt};
pub use lease::{LEASE_FILE, LeaseError, ProfileLease};
pub use runtime::{
    AIDEN_CONFIG_DIR_ENV, AIDEN_DEV_GLOBAL_SHORTCUTS_ENV, AIDEN_DIR_NAME, AIDEN_RUNTIME_PROFILE_ENV, Bootstrapped,
    DEVELOPMENT_APP_NAME, PRODUCTION_APP_NAME, ProfileError, RuntimeProfile, RuntimeProfileId, RuntimeProfileInput,
    aiden_config_dir, bootstrap, electron_app_data, home_dir, is_development_runtime, resolve_runtime_profile,
};
pub use runtime_mode::{is_packaged_build_for, is_packaged_runtime, is_packaged_runtime_for};
pub use singleton::{
    ClaimOptions, HostProbe, LockOwner, RealHost, SecondInstance, SingletonClaim, SingletonError, SingletonLockWatch,
    activate, can_take_over_live_pid, claim, claim_replacing_stale, encode_start, is_aiden_or_electron_executable,
    is_dead_socket_error, parse_start, probe, read_lock_target,
};
