//! Rows of the `⌘/` keyboard shortcuts list (`renderer/lib/shortcut-sheet.ts`): every command
//! that has a key plus the built-in keys, grouped the way people look for them.

use std::collections::BTreeMap;

use crate::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use crate::built_in_keys::{BUILT_IN_KEYS, BuiltInKeySection};
use crate::command::{CommandCapability, CommandCategory};
use crate::commands::{COMMANDS, CommandId};
use crate::overrides::EffectiveBindings;

/// One row of the shortcut sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSheetRow {
    pub id: String,
    pub title: String,
    /// Built-in keys only: when the key applies.
    pub description: Option<String>,
    pub keys: Vec<String>,
    pub also_keys: Vec<String>,
    /// The two keys are the ends of a run (`⌘1` to `⌘9`), not a pair.
    pub range: bool,
}

/// One titled section of the shortcut sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSheetSection {
    pub title: &'static str,
    pub rows: Vec<ShortcutSheetRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SheetSection {
    General,
    MovingAround,
    InAChat,
    Workspace,
    DesignCanvas,
}

impl SheetSection {
    const ORDER: [Self; 5] = [Self::General, Self::MovingAround, Self::InAChat, Self::Workspace, Self::DesignCanvas];

    const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::MovingAround => "Moving around",
            Self::InAChat => "In a chat",
            Self::Workspace => "Workspace",
            Self::DesignCanvas => "Design canvas",
        }
    }
}

const JUMP_IDS: [CommandId; 9] = [
    CommandId::ChatJump1,
    CommandId::ChatJump2,
    CommandId::ChatJump3,
    CommandId::ChatJump4,
    CommandId::ChatJump5,
    CommandId::ChatJump6,
    CommandId::ChatJump7,
    CommandId::ChatJump8,
    CommandId::ChatJump9,
];

fn category_section(category: CommandCategory) -> SheetSection {
    match category {
        CommandCategory::Aiden | CommandCategory::Settings => SheetSection::General,
        CommandCategory::Navigate => SheetSection::MovingAround,
        CommandCategory::Chat => SheetSection::InAChat,
        CommandCategory::Tools => SheetSection::Workspace,
    }
}

fn section_of(id: CommandId, category: CommandCategory) -> SheetSection {
    match id {
        CommandId::CommandPaletteToggle
        | CommandId::ChatNew
        | CommandId::ChatNewIn
        | CommandId::ChatSearch
        | CommandId::ModelChange
        | CommandId::WorkspaceOpenFolder
        | CommandId::WorkspaceOpenPreferredEditor => SheetSection::General,
        CommandId::ChatPrevious | CommandId::ChatNext => SheetSection::MovingAround,
        CommandId::DesignCanvasFind => SheetSection::DesignCanvas,
        _ if JUMP_IDS.contains(&id) => SheetSection::MovingAround,
        _ => category_section(category),
    }
}

fn built_in_section(section: BuiltInKeySection) -> SheetSection {
    match section {
        BuiltInKeySection::MovingAround => SheetSection::MovingAround,
        BuiltInKeySection::InAChat => SheetSection::InAChat,
        BuiltInKeySection::DesignCanvas => SheetSection::DesignCanvas,
    }
}

/// Builds the grouped shortcut sheet rows (`shortcutSheet`), filtered by capabilities and `query`.
#[must_use]
pub fn shortcut_sheet(
    bindings: &EffectiveBindings,
    has_capability: impl Fn(CommandCapability) -> bool,
    platform: KeyboardPlatform,
    query: &str,
) -> Vec<ShortcutSheetSection> {
    let mut rows: BTreeMap<SheetSection, Vec<(ShortcutSheetRow, String)>> = BTreeMap::new();
    for section in SheetSection::ORDER {
        rows.insert(section, Vec::new());
    }

    let push_row = |rows: &mut BTreeMap<SheetSection, Vec<(ShortcutSheetRow, String)>>,
                    section: SheetSection,
                    row: ShortcutSheetRow,
                    words: &[&str]| {
        let mut hay = Vec::new();
        hay.push(row.title.clone());
        if let Some(desc) = &row.description {
            hay.push(desc.clone());
        }
        hay.extend(words.iter().map(|w| (*w).to_owned()));
        for key in row.keys.iter().chain(row.also_keys.iter()) {
            hay.push(pretty_accelerator_for_platform(Some(key), platform));
        }
        let search_text = hay.join(" ").to_lowercase();
        if let Some(bucket) = rows.get_mut(&section) {
            bucket.push((row, search_text));
        }
    };

    let jumps_are_default = JUMP_IDS.iter().enumerate().all(|(index, id)| {
        let expected = format!("Command+{}", index + 1);
        bindings.get(*id) == Some(expected.as_str())
    });

    for cmd in COMMANDS {
        let Some(binding) = bindings.get(cmd.id) else { continue };
        if binding.is_empty() || !(cmd.show_in_palette || cmd.show_in_settings) {
            continue;
        }
        if cmd.requires_capability.is_some_and(|cap| !has_capability(cap)) {
            continue;
        }
        if jumps_are_default && JUMP_IDS.contains(&cmd.id) {
            if cmd.id != CommandId::ChatJump1 {
                continue;
            }
            push_row(
                &mut rows,
                section_of(cmd.id, cmd.category),
                ShortcutSheetRow {
                    id: "chat.jump".to_owned(),
                    title: "Open a chat by its number".to_owned(),
                    description: None,
                    keys: vec!["Command+1".to_owned(), "Command+9".to_owned()],
                    also_keys: Vec::new(),
                    range: true,
                },
                &["jump", "number", "chat", "bot"],
            );
            continue;
        }
        push_row(
            &mut rows,
            section_of(cmd.id, cmd.category),
            ShortcutSheetRow {
                id: cmd.id.as_str().to_owned(),
                title: cmd.title.to_owned(),
                description: None,
                keys: vec![binding.to_owned()],
                also_keys: Vec::new(),
                range: false,
            },
            cmd.keywords,
        );
    }

    for key in BUILT_IN_KEYS {
        if key.requires_capability.is_some_and(|cap| !has_capability(cap)) {
            continue;
        }
        push_row(
            &mut rows,
            built_in_section(key.section),
            ShortcutSheetRow {
                id: format!("built-in.{}", key.id),
                title: key.title.to_owned(),
                description: Some(key.description.to_owned()),
                keys: key.keys.iter().map(|s| (*s).to_owned()).collect(),
                also_keys: key.also_keys.iter().map(|s| (*s).to_owned()).collect(),
                range: false,
            },
            &[],
        );
    }

    let needle = query.trim().to_lowercase();
    SheetSection::ORDER
        .into_iter()
        .filter_map(|section| {
            let filtered: Vec<ShortcutSheetRow> = rows
                .remove(&section)
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, hay)| needle.is_empty() || hay.contains(&needle))
                .map(|(row, _)| row)
                .collect();
            (!filtered.is_empty()).then_some(ShortcutSheetSection { title: section.title(), rows: filtered })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overrides::{Undefined, effective_bindings};

    #[test]
    fn groups_commands_and_built_in_keys_and_filters_by_query() {
        let bindings = effective_bindings(Undefined, None);
        let sections = shortcut_sheet(&bindings, |_| false, KeyboardPlatform::Darwin, "");
        let titles: Vec<&str> = sections.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["General", "Moving around", "In a chat", "Workspace"]);
        let moving = sections.iter().find(|s| s.title == "Moving around").unwrap();
        let jump = moving.rows.iter().find(|r| r.id == "chat.jump").unwrap();
        assert!(jump.range);
        assert_eq!(jump.keys, ["Command+1", "Command+9"]);

        let filtered = shortcut_sheet(&bindings, |_| false, KeyboardPlatform::Darwin, "F6");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].rows[0].id, "built-in.areas");
    }
}
