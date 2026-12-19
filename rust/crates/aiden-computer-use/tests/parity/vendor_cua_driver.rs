//! port-of: scripts/vendor-cua-driver.test.mjs

use std::path::Path;

use aiden_computer_use::{binary, contract};
use serde_json::{Value, json};

/// ts: checked-in cua-driver provenance exactly matches the compiled pins
#[test]
fn checked_in_cua_driver_provenance_exactly_matches_the_compiled_pins() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/computer-use/cua-driver-artifact.json");
    let checked_in: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    // The pins the app checks before it runs the driver; the archive fields are the vendor script's.
    let version = contract::CUA_DRIVER_VERSION;
    let tag = format!("cua-driver-rs-v{version}");
    let asset = format!("cua-driver-rs-{version}-darwin-universal-binary.tar.gz");
    assert_eq!(
        checked_in,
        json!({
            "schemaVersion": 1,
            "upstream": "https://github.com/trycua/cua",
            "tag": tag,
            "sourceCommit": "6d6c734c127025fb39ad5d585a10382808b39dc1",
            "version": version,
            "platform": "darwin",
            "architecture": "universal",
            "asset": asset,
            "url": format!("https://github.com/trycua/cua/releases/download/{tag}/{asset}"),
            "sha256": "584e44435a26f5aa90c2f0097242307efbd63e843fc3f61072147c1963b0e592",
            "binarySha256": binary::CUA_DRIVER_BINARY_SHA256,
            "upstreamSigningIdentifier": binary::CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER,
            "upstreamSigningTeamId": binary::CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID,
            "license": "MIT",
            "releaseChannel": "pre-release",
        })
    );
    // The contract module repeats the pins, and the codesign requirement spells them out.
    assert_eq!(contract::CUA_DRIVER_BINARY_SHA256, binary::CUA_DRIVER_BINARY_SHA256);
    assert_eq!(contract::CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER, binary::CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER);
    assert_eq!(contract::CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID, binary::CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID);
    assert_eq!(
        binary::CUA_DRIVER_UPSTREAM_SIGNING_REQUIREMENT,
        format!(
            "anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{}\"",
            binary::CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER,
            binary::CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID
        )
    );
}
