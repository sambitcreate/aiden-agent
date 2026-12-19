//! port-of: renderer/shared/computer-noun.test.ts

use aiden_shared::bots::computer_noun::{local_computer_noun_str, this_computer_label};

/// ts: names the local computer a Mac only on macOS
#[test]
fn names_the_local_computer_a_mac_only_on_macos() {
    assert_eq!(local_computer_noun_str(Some("darwin")), "Mac");
    assert_eq!(local_computer_noun_str(Some("linux")), "computer");
    assert_eq!(local_computer_noun_str(Some("other")), "computer");
    assert_eq!(local_computer_noun_str(None), "computer");
    assert_eq!(this_computer_label(Some("darwin")), "This Mac");
    assert_eq!(this_computer_label(Some("linux")), "This computer");
}
