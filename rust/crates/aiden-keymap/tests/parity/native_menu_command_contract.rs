//! port-of: main/services/native-menu-command-contract.test.ts
//!
//! The other four cases grep Electron sources (main/index.ts, handlers/shortcuts.ts,
//! services/shortcut.ts) and are excluded in the ledger as `electron-source-grep`.

use std::collections::BTreeSet;

use aiden_core::Platform;
use aiden_keymap::menu::{CommandItemMode, MenuAction, MenuNode, MenuTemplateInput, application_menu_template};
use aiden_keymap::{COMMANDS, CommandId, command};

/// ts: catalog native-menu ownership exactly matches derived Electron accelerators
#[test]
fn catalog_native_menu_ownership_exactly_matches_derived_electron_accelerators() {
    let defaults = |id: CommandId| command(id).default_binding.map(str::to_owned);
    let menu = application_menu_template(&MenuTemplateInput {
        platform: Platform::MacOs,
        app_name: "Aiden Agent",
        bindings: &defaults,
        available: None,
    });
    let mut owned = BTreeSet::new();
    let mut shown = BTreeSet::new();
    fn invoke(items: &[MenuNode], owned: &mut BTreeSet<&'static str>, shown: &mut BTreeSet<&'static str>) {
        for item in items {
            if item.clickable()
                && let Some(MenuAction::DeliverCommand(id)) = item.click(None)
            {
                if item.register_accelerator == Some(false) {
                    assert_eq!(item.command.map(|(_, mode)| mode), Some(CommandItemMode::Shown));
                    shown.insert(id.as_str());
                } else {
                    owned.insert(id.as_str());
                }
            }
            if let Some(submenu) = &item.submenu {
                invoke(submenu, owned, shown);
            }
        }
    }
    invoke(&menu, &mut owned, &mut shown);
    let catalog: BTreeSet<&str> =
        COMMANDS.iter().filter(|definition| definition.native_menu == Some(true)).map(|d| d.id.as_str()).collect();
    assert_eq!(owned, catalog);
    for id in shown {
        assert!(!catalog.contains(id), "{id}");
    }
}
