//! What the person switched under a Bot's Tools and has not saved yet, kept as the switches
//! themselves. Saving applies them to the access the Bot has at that moment, so a tool switched
//! off elsewhere meanwhile stays off, and one granted elsewhere stays granted. Main keeps the whole
//! edited list and writes it over whatever was saved since (`rebaseBotEditorAccessDraft`).

use crate::bot_access_draft::{
    BOT_WEB_SEARCH_CAPABILITY_LABEL, BotAccessDraft, BotCapabilityCatalog, BotCapabilityOption, BotTool, BotToolKey,
    BotToolRef, bot_tools_of, disable_bot_tool, enable_bot_tool,
};

/// One unsaved switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotToolChange {
    Set {
        tool: BotTool,
        on: bool,
    },
    /// "Use everything": Full access, with every tool on.
    Everything,
}

/// One tool, app or skill of a Bot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotToolStatus {
    pub tool: BotTool,
    pub on: bool,
    /// False for an app that is signed out, switched off or gone.
    pub available: bool,
}

/// Web search is a switch of its own in Full access and one of the capabilities in Custom access.
fn is_web_search(tool: &BotTool) -> bool {
    match tool.key {
        BotToolKey::WebSearch => true,
        BotToolKey::OtherCapabilityIds => tool.label == BOT_WEB_SEARCH_CAPABILITY_LABEL,
        _ => false,
    }
}

fn same_tool(left: &BotTool, right: &BotTool) -> bool {
    (left.key == right.key && left.id == right.id) || (is_web_search(left) && is_web_search(right))
}

/// `tool` as `draft` names it.
fn named_in(catalog: &BotCapabilityCatalog, draft: &BotAccessDraft, tool: &BotTool) -> Option<BotToolRef> {
    if !is_web_search(tool) {
        return Some(tool.into());
    }
    if draft.uses_full_access {
        return Some(BotToolRef::new(BotToolKey::WebSearch, "web"));
    }
    let web = catalog.other_capabilities.iter().find(|option| option.label == BOT_WEB_SEARCH_CAPABILITY_LABEL)?;
    Some(BotToolRef::new(BotToolKey::OtherCapabilityIds, web.id.clone()))
}

/// `saved` with `changes` made to it, in their order.
pub fn with_tool_changes(
    catalog: &BotCapabilityCatalog,
    saved: &BotAccessDraft,
    changes: &[BotToolChange],
) -> BotAccessDraft {
    changes.iter().fold(saved.clone(), |draft, change| match change {
        BotToolChange::Everything => BotAccessDraft { uses_full_access: true, web_search_enabled: true, ..draft },
        BotToolChange::Set { tool, on } => match named_in(catalog, &draft, tool) {
            Some(tool) if *on => enable_bot_tool(&draft, &tool),
            Some(tool) => disable_bot_tool(catalog, &draft, &tool),
            None => draft,
        },
    })
}

/// Adds a switch to `changes`. One that only takes an earlier switch back leaves nothing to save.
pub fn switch_tool(
    catalog: &BotCapabilityCatalog,
    saved: &BotAccessDraft,
    changes: &mut Vec<BotToolChange>,
    tool: &BotTool,
    on: bool,
) {
    changes.retain(|change| !matches!(change, BotToolChange::Set { tool: earlier, .. } if same_tool(earlier, tool)));
    let now = bot_tool_list(catalog, saved, changes).into_iter().find(|status| same_tool(&status.tool, tool));
    if now.is_none_or(|status| status.on != on) {
        changes.push(BotToolChange::Set { tool: tool.clone(), on });
    }
}

/// "Use everything" in `changes`: it replaces the switches before it.
pub fn use_every_tool(saved: &BotAccessDraft, changes: &mut Vec<BotToolChange>) {
    changes.clear();
    if !(saved.uses_full_access && saved.web_search_enabled) {
        changes.push(BotToolChange::Everything);
    }
}

/// Every tool, app and skill of this Bot with `changes` made: what it can use, what is off, and what
/// it was given or denied that this computer can't offer right now.
pub fn bot_tool_list(
    catalog: &BotCapabilityCatalog,
    saved: &BotAccessDraft,
    changes: &[BotToolChange],
) -> Vec<BotToolStatus> {
    let draft = with_tool_changes(catalog, saved, changes);
    let tools = bot_tools_of(catalog, &draft);
    let mut list: Vec<BotToolStatus> = Vec::new();
    for (found, on) in [(tools.on, true), (tools.off, false)] {
        list.extend(found.into_iter().map(|tool| BotToolStatus { tool, on, available: true }));
    }
    if !draft.uses_full_access {
        let no_skills: &[BotCapabilityOption] = &[];
        // Skills that are switched off for the whole app are listed above; their grants wait.
        let skills = if catalog.skills_enabled == Some(false) { no_skills } else { &catalog.skills };
        for (key, group, options, granted, gone) in [
            (
                BotToolKey::ConnectionIds,
                "Connected apps",
                catalog.connections.as_slice(),
                &draft.connection_ids,
                "Removed app",
            ),
            (BotToolKey::SkillIds, "Skills", skills, &draft.skill_ids, "Removed skill"),
            (
                BotToolKey::OtherCapabilityIds,
                "More",
                catalog.other_capabilities.as_slice(),
                &draft.other_capability_ids,
                "Removed tool",
            ),
        ] {
            let tool = |id: &str, label: &str, description: Option<String>| BotTool {
                key,
                id: id.to_owned(),
                label: label.to_owned(),
                group,
                description,
            };
            for option in options.iter().filter(|option| !option.available) {
                list.push(BotToolStatus {
                    tool: tool(&option.id, &option.label, option.description.clone()),
                    on: granted.contains(&option.id),
                    available: false,
                });
            }
            let known = |id: &str| list.iter().any(|status| status.tool.key == key && status.tool.id == id);
            let unknown: Vec<&String> = granted.iter().filter(|id| !known(id)).collect();
            list.extend(unknown.into_iter().map(|id| BotToolStatus {
                tool: tool(id, gone, None),
                on: true,
                available: false,
            }));
        }
    }
    // A switch for something this computer no longer names stays in sight until it is saved.
    for change in changes {
        if let BotToolChange::Set { tool, on } = change
            && !list.iter().any(|status| same_tool(&status.tool, tool))
        {
            list.push(BotToolStatus { tool: tool.clone(), on: *on, available: false });
        }
    }
    list
}
