//! Rune test harness: mount, query by role/name, input, `tree()`, `snap()` and goldens
//! (`assert_tree`, `assert_rects`, `assert_pixels`). Dev-only (master plan 5.3–5.7).
//!
//! [`Harness`] wraps a headless `rune::Runtime` the way Testing Library wraps the DOM: tests find
//! elements by role and accessible name, click and type, read focus, and step a fake clock.
//! [`golden`] compares Rune output with the React reference shots under
//! `rust/parity/reference/<shard>/<story>/`.

#![forbid(unsafe_code)]

pub mod golden;
mod harness;
pub mod keys;

pub use harness::{FileDialogCall, Harness, Node, RENDER_SCALE, Snap};
pub use keys::parse_chord;

/// The repository root (`rust/crates/aiden-rune-test/../../..`).
///
/// Prefers the checkout of the test that is running (cargo sets `CARGO_MANIFEST_DIR` for test
/// processes): `env!` is fixed when this crate compiles, and two copies of the workspace that
/// share one target directory share this crate's build too, so a build from another copy would
/// otherwise point every golden at that copy's references.
pub fn repo_root() -> std::path::PathBuf {
    let runtime = aiden_core::EnvSnapshot::capture(["CARGO_MANIFEST_DIR"]);
    if let Some(dir) = runtime.get("CARGO_MANIFEST_DIR")
        && let Some(root) =
            std::path::Path::new(dir).ancestors().find(|p| p.join("rust/tools/reference-shots").is_dir())
    {
        return root.to_path_buf();
    }
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(3).map_or_else(|| here.to_path_buf(), std::path::Path::to_path_buf)
}

/// Whether pixel and rect goldens run here: macOS by default, Linux only when
/// `AIDEN_GOLDEN_PLATFORM=linux` selects the Linux Chromium references (see the container recipe
/// in `rust/tools/linux`), and never under `RUNE_ALLOW_NO_GPU=1`. Elsewhere one line is printed
/// and the caller skips; tree goldens always run.
pub fn pixel_goldens_enabled(what: &str) -> bool {
    if golden::platform::pixels_enabled() {
        return true;
    }
    println!(
        "aiden-rune-test: skipping {what} golden (pixel and rect goldens run on macOS, or on Linux with \
         AIDEN_GOLDEN_PLATFORM=linux and the rust/tools/linux container)"
    );
    false
}
