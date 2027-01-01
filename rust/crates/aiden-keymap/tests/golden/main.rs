//! Keymap goldens against the TS catalog: all 73 ids, their catalog data and effective default
//! chords, how macOS and Linux spell each chord, and the native menu on both platforms.
//!
//! The fixture is `rust/parity/fixtures/shell-core/keybindings.json`, written by
//! `rust/tools/ts-fixtures/shell-core/keybindings.mjs` (`cargo xtask parity fixtures shell-core`,
//! after `npm ci`). Until it exists the test prints `skip:` and passes.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use aiden_core::Platform;
use aiden_json::{Value, parse};
use aiden_keymap::menu::{MenuAction, MenuNode, MenuTemplateInput, application_menu_template};
use aiden_keymap::{
    COMMAND_IDS, COMMANDS, CommandCategory, CommandId, CommandScope, KeyboardPlatform, Undefined,
    aria_key_shortcut_for_platform, effective_bindings, electron_accelerator_for_platform,
    pretty_accelerator_for_platform,
};

fn fixture() -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/shell-core/keybindings.json");
    let text = std::fs::read_to_string(path).ok()?;
    Some(parse(&text).expect("fixture is JSON"))
}

fn opt_str(value: Option<&str>) -> Value {
    value.map_or(Value::Null, Value::from)
}

fn category(c: CommandCategory) -> &'static str {
    match c {
        CommandCategory::Aiden => "Aiden",
        CommandCategory::Chat => "Chat",
        CommandCategory::Navigate => "Navigate",
        CommandCategory::Tools => "Tools",
        CommandCategory::Settings => "Settings",
    }
}

fn scope(s: CommandScope) -> &'static str {
    match s {
        CommandScope::Global => "global",
        CommandScope::App => "app",
        CommandScope::Chat => "chat",
        CommandScope::FileEditor => "fileEditor",
        CommandScope::Composer => "composer",
    }
}

fn spelled(binding: Option<&str>, keyboard: KeyboardPlatform, platform: Platform) -> Value {
    aiden_json::json!({
        "electron": opt_str(binding.map(|b| electron_accelerator_for_platform(b, platform)).as_deref()),
        "pretty": pretty_accelerator_for_platform(binding, keyboard),
        "aria": opt_str(aria_key_shortcut_for_platform(binding, keyboard).as_deref()),
    })
}

fn rust_commands() -> Value {
    let effective = effective_bindings(Undefined, None);
    Value::Array(
        COMMANDS
            .iter()
            .map(|d| {
                let binding = effective.get(d.id);
                aiden_json::json!({
                    "id": d.id.as_str(),
                    "title": d.title,
                    "category": category(d.category),
                    "scope": scope(d.scope),
                    "global": d.global,
                    "defaultBinding": opt_str(d.default_binding),
                    "defaultEnabled": d.default_enabled,
                    "nativeMenu": d.native_menu,
                    "requiresCapability": opt_str(d.requires_capability.map(|c| c.as_str())),
                    "showInPalette": d.show_in_palette,
                    "showInSettings": d.show_in_settings,
                    "effective": opt_str(binding),
                    "darwin": spelled(binding, KeyboardPlatform::Darwin, Platform::MacOs),
                    "linux": spelled(binding, KeyboardPlatform::Linux, Platform::Linux),
                })
            })
            .collect(),
    )
}

fn simplify(items: &[MenuNode]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|item| {
                let click = item.click(None).map(|action| match action {
                    MenuAction::DeliverCommand(id) => id.as_str().to_owned(),
                    MenuAction::CheckForUpdates => "action:checkForUpdates".to_owned(),
                    MenuAction::Reload { ignore_cache } => format!("action:reload:{ignore_cache}"),
                });
                aiden_json::json!({
                    "label": opt_str(item.label.as_deref()),
                    "role": opt_str(item.role.map(|r| r.as_str())),
                    "separator": item.separator,
                    "accelerator": opt_str(item.accelerator.as_deref()),
                    "registerAccelerator": item.register_accelerator,
                    "enabled": item.enabled,
                    "click": opt_str(click.as_deref()),
                    "submenu": item.submenu.as_deref().map_or(Value::Null, simplify),
                })
            })
            .collect(),
    )
}

fn rust_menu(platform: Platform) -> Value {
    let effective = effective_bindings(Undefined, None);
    let lookup = |id: CommandId| effective.get(id).map(str::to_owned);
    simplify(&application_menu_template(&MenuTemplateInput {
        platform,
        app_name: "Aiden Agent",
        bindings: &lookup,
        available: None,
    }))
}

#[test]
fn keymap_matches_the_ts_catalog_on_macos_and_linux() {
    let Some(fixture) = fixture() else {
        println!("skip: keybindings.json is missing; run `cargo xtask parity fixtures shell-core` after `npm ci`");
        return;
    };
    let ids: Vec<&str> = COMMAND_IDS.iter().map(|id| id.as_str()).collect();
    let ts_ids: Vec<&str> = fixture
        .get("commandIds")
        .and_then(Value::as_array)
        .expect("commandIds")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(ids, ts_ids);
    assert_eq!(ids.len(), 73);

    let ts_commands = fixture.get("commands").and_then(Value::as_array).expect("commands");
    let Value::Array(rust) = rust_commands() else { unreachable!() };
    assert_eq!(rust.len(), ts_commands.len());
    for (mine, theirs) in rust.iter().zip(ts_commands) {
        let id = theirs.get("id").and_then(Value::as_str).unwrap_or_default();
        assert_eq!(mine, theirs, "{id}");
    }
    let menus = fixture.get("menus").expect("menus");
    assert_eq!(&rust_menu(Platform::MacOs), menus.get("darwin").expect("darwin"), "darwin menu");
    assert_eq!(&rust_menu(Platform::Linux), menus.get("linux").expect("linux"), "linux menu");
}
