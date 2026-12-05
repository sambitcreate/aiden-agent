//! Rust-only: the committed ledger matches its JSON schema and passes `parity check`.

#![allow(clippy::expect_used, reason = "test helpers fail the test loudly")]

use std::path::Path;

use aiden_xtask::parity::{self, CheckOptions, Context, Severity};
use aiden_xtask::paths::Repo;
use aiden_xtask::seed::{appendix_a, shard_for_package};
use serde_json::{Value, json};

fn parity_dir() -> std::path::PathBuf {
    Repo::from_build().parity()
}

fn read(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json")
}

fn validator(schema: &Value, def: &str) -> jsonschema::Validator {
    let wrapper = json!({ "$ref": format!("#/$defs/{def}"), "$defs": schema["$defs"].clone() });
    jsonschema::validator_for(&wrapper).expect("schema compiles")
}

#[test]
fn the_index_and_every_shard_match_the_schema() {
    let schema = read(&parity_dir().join("tests.schema.json"));
    let index = read(&parity_dir().join("tests.json"));
    let index_validator = validator(&schema, "index");
    assert!(
        index_validator.is_valid(&index),
        "{:?}",
        index_validator.iter_errors(&index).map(|e| e.to_string()).collect::<Vec<_>>()
    );
    let shard_validator = validator(&schema, "shard");
    for shard in index["shards"].as_array().expect("shards") {
        let path = parity_dir().join("entries").join(format!("{}.json", shard.as_str().expect("name")));
        let entries = read(&path);
        let errors: Vec<String> = shard_validator.iter_errors(&entries).take(5).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{}: {errors:?}", path.display());
    }
}

#[test]
fn the_schema_rejects_an_entry_without_its_required_fields() {
    let schema = read(&parity_dir().join("tests.schema.json"));
    let shard = validator(&schema, "shard");
    let base = json!({"ts": "main/a.test.ts", "area": "shell", "spec": "docs/x.md", "kind": "unit", "milestone": "later", "status": "pending"});
    assert!(shard.is_valid(&json!([base.clone()])));
    let mut na = base.clone();
    na["status"] = json!("not-applicable");
    assert!(!shard.is_valid(&json!([na.clone()])));
    na["naCategory"] = json!("replaced");
    na["reason"] = json!("moved");
    assert!(!shard.is_valid(&json!([na.clone()])), "replaced needs coveredBy");
    let mut ported = base;
    ported["status"] = json!("ported");
    assert!(!shard.is_valid(&json!([ported])), "ported needs rust and portedAgainst");
}

#[test]
fn the_committed_ledger_passes_the_checker() {
    let ctx = Context::load(&Repo::from_build()).expect("load");
    let errors: Vec<String> = parity::check(&ctx, &CheckOptions::default())
        .into_iter()
        .filter(|p| p.severity == Severity::Error)
        .map(|p| p.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn appendix_a_assigns_every_v01_entry_to_its_package_shard() {
    let repo = Repo::from_build();
    let plan = std::fs::read_to_string(repo.root.join("docs/plans/rust-rune-port-plan.md")).expect("plan");
    let v01 = appendix_a(&plan);
    let ctx = Context::load(&repo).expect("load");
    for (ts, package) in &v01 {
        let (shard, entry) = ctx.ledger.entries().find(|(_, e)| &e.ts == ts).unwrap_or_else(|| panic!("{ts} missing"));
        assert_eq!((shard, entry.milestone.as_str()), (shard_for_package(package).as_str(), "v0.1"), "{ts}");
    }
    let v01_entries = ctx.ledger.entries().filter(|(_, e)| e.milestone == "v0.1").count();
    assert_eq!(v01_entries, v01.len(), "only Appendix A files are v0.1");
}

#[test]
fn package_ids_map_to_shards() {
    assert_eq!(shard_for_package("scaffold"), "foundation");
    assert_eq!(shard_for_package("w1-storage"), "storage");
    assert_eq!(shard_for_package("w2-models-ui"), "models-ui");
    assert_eq!(shard_for_package("w3-server"), "server");
}
