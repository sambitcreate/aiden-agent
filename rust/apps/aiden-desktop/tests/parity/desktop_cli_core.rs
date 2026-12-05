//! port-of: main/desktop-cli-core.test.ts

use aiden_desktop::core::desktop_cli::desktop_version_requested;

/// ts: packaged desktop recognizes only an explicit user --version argument
#[test]
fn packaged_desktop_recognizes_only_an_explicit_user_version_argument() {
    assert!(!desktop_version_requested(&["/opt/Aiden Agent/aiden-agent"], false));
    assert!(desktop_version_requested(&["/opt/Aiden Agent/aiden-agent", "--no-sandbox", "--version"], false));
}

/// ts: development desktop does not mistake the application path for an argument
#[test]
fn development_desktop_does_not_mistake_the_application_path_for_an_argument() {
    assert!(!desktop_version_requested(&["/repo/node_modules/.bin/electron", "--version"], true));
    assert!(desktop_version_requested(&["/repo/node_modules/.bin/electron", "/repo", "--version"], true));
}
