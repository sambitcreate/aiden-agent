//! Copy parity: every slash command's name, aliases, palette title, description and search
//! keywords match the shipped TS catalog. The golden is
//! `rust/parity/fixtures/transcript-core/copy.json`, written by
//! `rust/tools/ts-fixtures/transcript-core/copy.mjs` (`cargo xtask parity fixtures transcript-core`).

use aiden_json::Value;
use aiden_slash::catalog::{SLASH_COMMANDS, V0_1_ACTIVE_COMMANDS};
use pretty_assertions::assert_eq;

fn strings(value: &Value, key: &str) -> Vec<String> {
    match value.get(key) {
        Some(Value::String(text)) => vec![text.to_string()],
        Some(Value::Array(items)) => items.iter().map(|item| item.as_str().expect("string item").to_owned()).collect(),
        _ => panic!("slash command fixture has no {key}"),
    }
}

#[test]
fn slash_catalog_copy_matches_ts() {
    let text = aiden_testkit::repo_file("rust/parity/fixtures/transcript-core/copy.json");
    let copy = aiden_json::parse(&text).expect("copy.json parses");
    let commands = copy.get("slashCommands").and_then(Value::as_array).expect("slashCommands");
    let ts: Vec<[Vec<String>; 5]> = commands
        .iter()
        .map(|command| {
            [
                strings(command, "name"),
                strings(command, "aliases"),
                strings(command, "title"),
                strings(command, "description"),
                strings(command, "keywords"),
            ]
        })
        .collect();
    let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
    let rust: Vec<[Vec<String>; 5]> = SLASH_COMMANDS
        .iter()
        .map(|command| {
            [
                owned(&[command.name]),
                owned(command.aliases),
                owned(&[command.title]),
                owned(&[command.description]),
                owned(command.keywords),
            ]
        })
        .collect();
    assert_eq!(rust, ts);
}

#[test]
fn v0_1_active_commands_are_catalog_commands() {
    for name in V0_1_ACTIVE_COMMANDS {
        assert!(SLASH_COMMANDS.iter().any(|command| command.name == name), "{name} is not in the catalog");
    }
}
