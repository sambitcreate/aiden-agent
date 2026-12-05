//! Platform-specific tests: `process.platform === "darwin"` branches in TS tests.

pub use aiden_core::Platform;

/// Whether the test runs on `platform`. When it does not, prints one `skip:` line (so the skip is
/// visible in the test output) and returns `false`; the caller returns early.
#[must_use]
pub fn require(platform: Platform) -> bool {
    if Platform::current() == platform {
        return true;
    }
    println!("skip: this test needs {} (running on {})", platform.node_name(), Platform::current().node_name());
    false
}
