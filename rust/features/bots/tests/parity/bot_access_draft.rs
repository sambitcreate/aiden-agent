//! port-of: renderer/main/bots/bot-access-draft.test.ts

use aiden_feature_bots::bot_access_draft::{
    BOT_WEB_SEARCH_CAPABILITY_LABEL, BotAccessDraft, BotAccessState, BotAccessUpdate, BotAccessViewAccess,
    BotCapabilityCatalog, BotCapabilityOption, BotCustomAccess, BotFileScopeKind, BotFileScopeOption, BotModelOption,
    BotModelSelection, BotNoticeStatus, BotProviderOption, BotToolKey, BotToolRef, access_draft_from_state,
    bot_tools_of, build_bot_access_update, disable_bot_tool, enable_bot_tool,
};

fn catalog_fixture() -> BotCapabilityCatalog {
    BotCapabilityCatalog {
        revision: "catalog-1".to_owned(),
        providers: vec![
            BotProviderOption::new(
                "prov-text",
                "Text Service",
                true,
                vec![BotModelOption::new("model-text", "Writer", true).supports_images(false)],
            ),
            BotProviderOption::new(
                "prov-vision",
                "Vision Service",
                true,
                vec![BotModelOption::new("model-vision", "Seer", true).supports_images(true)],
            ),
        ],
        file_scopes: Vec::new(),
        shell_available: true,
        connections: vec![BotCapabilityOption::new("conn-mail", "Mail", true)],
        skills: Vec::new(),
        skills_enabled: None,
        other_capabilities: Vec::new(),
        notice: BotNoticeStatus::accepted_full(),
    }
}

pub(super) fn catalog() -> BotCapabilityCatalog {
    BotCapabilityCatalog {
        file_scopes: vec![
            BotFileScopeOption::new("fs-mac", "Your whole Mac", BotFileScopeKind::FullMac, true),
            BotFileScopeOption::new("fs-home", "Its own folder", BotFileScopeKind::BotHome, true),
            BotFileScopeOption::new("fs-docs", "Documents", BotFileScopeKind::ApprovedLocation, true),
        ],
        connections: vec![
            BotCapabilityOption::new("conn-mail", "Mail", true),
            BotCapabilityOption::new("conn-cal", "Calendar", true),
            BotCapabilityOption::new("conn-gone", "Old app", false),
        ],
        skills: vec![BotCapabilityOption::new("skill-notes", "Notes", true)],
        other_capabilities: vec![
            BotCapabilityOption::new("cap-web", BOT_WEB_SEARCH_CAPABILITY_LABEL, true),
            BotCapabilityOption::new("cap-browser", "Browser", true),
        ],
        ..catalog_fixture()
    }
}

pub(super) fn state(access: BotAccessViewAccess, web_search_enabled: Option<bool>) -> BotAccessState {
    BotAccessState {
        access,
        model_selection: Some(BotModelSelection::new("prov-vision", "model-vision")),
        vision_model_selection: None,
        web_search_enabled,
    }
}

pub(super) fn custom_access() -> BotCustomAccess {
    BotCustomAccess {
        provider_id: "prov-vision".to_owned(),
        model_id: "model-vision".to_owned(),
        file_scope_ids: vec!["fs-home".to_owned(), "fs-docs".to_owned()],
        shell_enabled: false,
        connection_ids: vec!["conn-mail".to_owned()],
        skill_ids: Vec::new(),
        other_capability_ids: vec!["cap-web".to_owned()],
    }
}

/// ts: an existing Custom Bot saves exactly the grants it had: the new page reads them as tools that are off
#[test]
fn an_existing_custom_bot_saves_exactly_the_grants_it_had_the_new_page_reads_them_as_tools_that_are_off() {
    let current = catalog();
    let custom = custom_access();
    let draft: BotAccessDraft =
        access_draft_from_state(Some(&state(BotAccessViewAccess::Custom(custom.clone()), None)), &current);
    let update = build_bot_access_update(&draft, &current).expect("update builds");
    assert_eq!(update.access_mode(), "custom");
    assert_eq!(update.custom(), Some(&custom));
    let tools = bot_tools_of(&current, &draft);
    let on_labels: Vec<&str> = tools.on.iter().map(|tool| tool.label.as_str()).collect();
    assert_eq!(on_labels, vec!["Mail", BOT_WEB_SEARCH_CAPABILITY_LABEL]);
    let mut off_labels: Vec<&str> = tools.off.iter().map(|tool| tool.label.as_str()).collect();
    off_labels.sort_unstable();
    assert_eq!(off_labels, vec!["Browser", "Calendar", "Notes", "Run commands"]);
    // Turning one back on adds that grant alone.
    let calendar = tools.off.iter().find(|tool| tool.label == "Calendar").expect("Calendar off");
    let widened = build_bot_access_update(&enable_bot_tool(&draft, &BotToolRef::from(calendar)), &current)
        .expect("widened update");
    assert_eq!(
        widened.custom().map(|custom| custom.connection_ids.clone()),
        Some(vec!["conn-mail".to_owned(), "conn-cal".to_owned()])
    );
}

/// ts: disabling a tool on an Everything Bot keeps every other available tool and the whole Mac, and nothing it lacked
#[test]
fn disabling_a_tool_on_an_everything_bot_keeps_every_other_available_tool_and_the_whole_mac_and_nothing_it_lacked() {
    let current = catalog();
    for web_search_enabled in [true, false] {
        let draft =
            access_draft_from_state(Some(&state(BotAccessViewAccess::Full, Some(web_search_enabled))), &current);
        let tools = bot_tools_of(&current, &draft);
        assert!(!tools.on.iter().any(|tool| tool.label == "Old app"), "an unavailable app is never a tool");
        let mail = tools.on.iter().find(|tool| tool.label == "Mail").expect("Mail on");
        let disabled = disable_bot_tool(&current, &draft, &BotToolRef::from(mail));
        let update = build_bot_access_update(&disabled, &current).expect("update builds");
        assert_eq!(update.access_mode(), "custom");
        let BotAccessUpdate::Custom { custom, .. } = update else { continue };
        assert_eq!(custom.file_scope_ids, vec!["fs-mac".to_owned()]);
        assert!(custom.shell_enabled);
        assert_eq!(custom.connection_ids, vec!["conn-cal".to_owned()]);
        assert_eq!(custom.skill_ids, vec!["skill-notes".to_owned()]);
        // Web search stays exactly as it was in Everything.
        assert_eq!(
            custom.other_capability_ids,
            if web_search_enabled {
                vec!["cap-web".to_owned(), "cap-browser".to_owned()]
            } else {
                vec!["cap-browser".to_owned()]
            }
        );
    }
}

/// ts: Web search on an Everything Bot is its own switch: off keeps Full access
#[test]
fn web_search_on_an_everything_bot_is_its_own_switch_off_keeps_full_access() {
    let current = catalog();
    let draft = access_draft_from_state(Some(&state(BotAccessViewAccess::Full, Some(true))), &current);
    let tools = bot_tools_of(&current, &draft);
    let web = tools.on.into_iter().find(|tool| tool.key == BotToolKey::WebSearch).expect("Web search switch");
    let disabled = disable_bot_tool(&current, &draft, &BotToolRef::from(&web));
    let update = build_bot_access_update(&disabled, &current).expect("update builds");
    assert_eq!(update.access_mode(), "full");
    assert_eq!(update.web_search_enabled(), Some(false));
    assert_eq!(
        bot_tools_of(&current, &draft).on.iter().filter(|tool| tool.label == BOT_WEB_SEARCH_CAPABILITY_LABEL).count(),
        1,
        "listed once"
    );
}

/// ts: without the whole Mac on offer, an Everything Bot keeps its own folder and every approved folder
#[test]
fn without_the_whole_mac_on_offer_an_everything_bot_keeps_its_own_folder_and_every_approved_folder() {
    let current = BotCapabilityCatalog {
        file_scopes: catalog()
            .file_scopes
            .into_iter()
            .filter(|scope| scope.kind != BotFileScopeKind::FullMac)
            .collect(),
        ..catalog()
    };
    let draft = access_draft_from_state(Some(&state(BotAccessViewAccess::Full, Some(true))), &current);
    let disabled = disable_bot_tool(&current, &draft, &BotToolRef::new(BotToolKey::Shell, "shell"));
    let update = build_bot_access_update(&disabled, &current).expect("update builds");
    let BotAccessUpdate::Custom { custom, .. } = update else { panic!("custom update") };
    assert_eq!(
        (custom.file_scope_ids, custom.shell_enabled),
        (vec!["fs-home".to_owned(), "fs-docs".to_owned()], false)
    );
}
