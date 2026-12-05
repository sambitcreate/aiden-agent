//! port-of: main/services/aiden-config-dir.test.ts

use std::path::Path;

use aiden_core::EnvSnapshot;
use aiden_profile::{AIDEN_CONFIG_DIR_ENV, AIDEN_DIR_NAME, aiden_config_dir};

const HOME: &str = "/Users/person";

fn with(value: &str) -> Result<std::path::PathBuf, String> {
    aiden_config_dir(&EnvSnapshot::from_pairs([(AIDEN_CONFIG_DIR_ENV, value)]), Path::new(HOME))
        .map_err(|e| e.to_string())
}

/// ts: defaults to ~/.aiden when no override is set
#[test]
fn defaults_to_aiden_when_no_override_is_set() {
    assert_eq!(aiden_config_dir(&EnvSnapshot::empty(), Path::new(HOME)).unwrap(), Path::new(HOME).join(AIDEN_DIR_NAME));
}

/// ts: an absolute override replaces the default root
#[test]
fn an_absolute_override_replaces_the_default_root() {
    assert_eq!(with("/srv/aiden-config").unwrap(), Path::new("/srv/aiden-config"));
}

/// ts: an override is normalized so a trailing slash cannot fork the path
#[test]
fn an_override_is_normalized_so_a_trailing_slash_cannot_fork_the_path() {
    assert_eq!(with("/srv/aiden-config/").unwrap(), Path::new("/srv/aiden-config"));
    assert_eq!(with("/srv/aiden-config/nested/..").unwrap(), Path::new("/srv/aiden-config"));
}

/// ts: surrounding whitespace does not defeat the override
#[test]
fn surrounding_whitespace_does_not_defeat_the_override() {
    assert_eq!(with("  /srv/aiden-config  ").unwrap(), Path::new("/srv/aiden-config"));
}

/// ts: an empty or whitespace-only override falls back to the default
#[test]
fn an_empty_or_whitespace_only_override_falls_back_to_the_default() {
    let expected = Path::new(HOME).join(AIDEN_DIR_NAME);
    assert_eq!(with("").unwrap(), expected);
    assert_eq!(with("   ").unwrap(), expected);
}

/// ts: a relative override is rejected instead of resolved against cwd
#[test]
fn a_relative_override_is_rejected_instead_of_resolved_against_cwd() {
    assert!(with("relative/aiden").unwrap_err().to_lowercase().contains("must be an absolute path"));
    assert!(with("./aiden").unwrap_err().contains("absolute"));
}
