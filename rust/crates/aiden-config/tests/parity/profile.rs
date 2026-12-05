//! port-of: main/services/profile.test.ts

use aiden_config::{ProfileNameError, normalize_profile_name, validate_profile_name};

/// ts: normalizes profile names without retaining control characters
#[test]
fn normalizes_profile_names_without_retaining_control_characters() {
    assert_eq!(normalize_profile_name("  Sambit\n\tBiswas  "), "Sambit Biswas");
    assert_eq!(normalize_profile_name("A\u{0000}iden"), "A iden");
    assert_eq!(normalize_profile_name("A\u{0085}iden"), "A iden");
}

/// ts: validates profile name presence and length
#[test]
fn validates_profile_name_presence_and_length() {
    assert_eq!(validate_profile_name("  Sambit Biswas ").unwrap(), "Sambit Biswas");
    let empty = validate_profile_name("\n\t").unwrap_err();
    assert_eq!(empty, ProfileNameError::Empty);
    assert!(empty.to_string().contains("Enter the name"));
    let long = validate_profile_name(&"x".repeat(81)).unwrap_err();
    assert!(long.to_string().contains("up to 80 characters"));
}
