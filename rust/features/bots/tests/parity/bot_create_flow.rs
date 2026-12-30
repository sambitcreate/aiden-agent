//! port-of: renderer/main/bots/bot-create-flow.test.tsx

use std::collections::BTreeMap;

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_create_flow::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BOT_PRESETS, BOT_STARTER_INSTRUCTIONS, BOT_TEMPLATE_STALE_MESSAGE, BotAccessNotice,
    BotAccessUpdate, BotCapabilityCatalog, BotCreateHost, BotCreateInput, BotCreateUi, BotDefinition, BotModelOption,
    BotPreset, BotProviderOption, CreateFromPresetInput, NoticeAcknowledgement, PresetCreateResult,
    bot_templates_dialog, bots_create_page, complete_bot_create, complete_create_from_preset, complete_open_existing,
    resolve_bot_preset_for_create,
};
use aiden_feature_bots::sprite::{BotAvatar, BotAvatarColor, BotAvatarShape};
use aiden_rune_test::{Harness, Node};
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El};

fn look() -> Look {
    Look { p: Pal::fallback(Scheme::Light), t: Type::at(14.0, 12.0), m: Motion::new(true) }
}

fn bot_fixture(id: &str, name: &str) -> BotDefinition {
    BotDefinition {
        id: id.to_owned(),
        revision: "rev-1".to_owned(),
        name: name.to_owned(),
        description: "Plans trips".to_owned(),
        instructions: "Plan trips.".to_owned(),
        avatar: BotAvatar::default(),
        created_at: 1,
        updated_at: 1,
    }
}

fn catalog_fixture(models: bool) -> BotCapabilityCatalog {
    BotCapabilityCatalog {
        revision: "catalog-1".to_owned(),
        providers: if models {
            vec![
                BotProviderOption {
                    id: "prov-text".to_owned(),
                    label: "Text Service".to_owned(),
                    available: true,
                    models: vec![BotModelOption {
                        id: "model-text".to_owned(),
                        label: "Writer".to_owned(),
                        available: true,
                        supports_images: false,
                    }],
                },
                BotProviderOption {
                    id: "prov-vision".to_owned(),
                    label: "Vision Service".to_owned(),
                    available: true,
                    models: vec![BotModelOption {
                        id: "model-vision".to_owned(),
                        label: "Seer".to_owned(),
                        available: true,
                        supports_images: true,
                    }],
                },
            ]
        } else {
            Vec::new()
        },
        notice: BotAccessNotice {
            version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
            requires_acknowledgement: false,
            accepted_at: Some("2026-10-01T00:00:00.000Z".to_owned()),
            accepted_decision: Some("continue_full".to_owned()),
        },
    }
}

struct TestHost {
    ui: BotCreateUi,
    bots: Vec<BotDefinition>,
    catalog: Option<BotCapabilityCatalog>,
    preset_bots: BTreeMap<String, String>,
    presets: Vec<BotPreset>,
    pathname: String,
    settings_section: Option<String>,
    opened_chats: Vec<String>,
    introduced: Vec<String>,
    create_calls: Vec<(BotCreateInput, BotAccessUpdate)>,
    preset_create_calls: Vec<CreateFromPresetInput>,
    get_calls: Vec<String>,
    ack_calls: Vec<NoticeAcknowledgement>,
}

impl TestHost {
    fn new(catalog: Option<BotCapabilityCatalog>) -> Self {
        Self {
            ui: BotCreateUi::new(),
            bots: Vec::new(),
            catalog,
            preset_bots: BTreeMap::new(),
            presets: BOT_PRESETS.clone(),
            pathname: "/bots".to_owned(),
            settings_section: None,
            opened_chats: Vec::new(),
            introduced: Vec::new(),
            create_calls: Vec::new(),
            preset_create_calls: Vec::new(),
            get_calls: Vec::new(),
            ack_calls: Vec::new(),
        }
    }
}

impl BotCreateHost for TestHost {
    fn create_ui(&self) -> &BotCreateUi {
        &self.ui
    }

    fn create_ui_mut(&mut self) -> &mut BotCreateUi {
        &mut self.ui
    }

    fn bots_list(&self) -> Vec<BotDefinition> {
        self.bots.clone()
    }

    fn capability_catalog(&self) -> Option<BotCapabilityCatalog> {
        self.catalog.clone()
    }

    fn acknowledge_access_notice(&mut self, ack: NoticeAcknowledgement) -> Option<Result<(), String>> {
        self.ack_calls.push(ack);
        Some(Ok(()))
    }

    fn create_bot(&mut self, input: BotCreateInput, access: BotAccessUpdate) -> Option<Result<BotDefinition, String>> {
        self.create_calls.push((input, access));
        // Held open: tests settle the awaited write deterministically.
        None
    }

    fn introduce(&mut self, bot_id: &str) -> bool {
        self.introduced.push(bot_id.to_owned());
        true
    }

    fn preset_bots(&self) -> BTreeMap<String, String> {
        self.preset_bots.clone()
    }

    fn create_from_preset(&mut self, input: CreateFromPresetInput) -> Option<Result<PresetCreateResult, String>> {
        self.preset_create_calls.push(input);
        None
    }

    fn get_bot(&mut self, bot_id: &str) -> Option<Result<Option<BotDefinition>, String>> {
        self.get_calls.push(bot_id.to_owned());
        None
    }

    fn open_chat(&mut self, bot_id: &str) {
        self.opened_chats.push(bot_id.to_owned());
        self.pathname = format!("/bots/{bot_id}/chat");
    }

    fn navigate_settings(&mut self, section: &str) {
        self.pathname = "/settings".to_owned();
        self.settings_section = Some(section.to_owned());
    }

    fn bot_created(&mut self, bot: &BotDefinition) {
        if !self.bots.iter().any(|existing| existing.id == bot.id) {
            self.bots.push(bot.clone());
        }
    }

    fn template_presets(&self) -> Vec<BotPreset> {
        self.presets.clone()
    }
}

const TEST_VIEWPORT: (f32, f32) = (1200.0, 1000.0);

fn page_view(state: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    bots_create_page(state, &look(), TEST_VIEWPORT)
}

fn templates_only_view(state: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    bot_templates_dialog(state, &look(), TEST_VIEWPORT)
}

fn mount(host: TestHost) -> Harness<TestHost> {
    let mut h = Harness::mount(host, page_view, TEST_VIEWPORT, false);
    h.settle();
    h
}

fn mount_templates(host: TestHost) -> Harness<TestHost> {
    let mut h = Harness::mount(host, templates_only_view, TEST_VIEWPORT, false);
    h.settle();
    h
}

fn states<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|child| walk(child, key))
    }
    walk(&h.a11y(), key)
        .and_then(|node| node.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_disabled<S>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|state| state == "disabled")
}

fn has_text<S>(h: &Harness<S>, needle: &str) -> bool {
    h.elements().iter().any(|element| {
        element.text.as_deref().is_some_and(|text| text.contains(needle))
            || element.label.as_deref().is_some_and(|text| text.contains(needle))
    })
}

fn subtree_paths<S>(h: &Harness<S>, root: &Node) -> Vec<String> {
    let prefix = format!("{}/", root.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.path == root.info.path || e.path.starts_with(&prefix))
        .map(|e| e.path)
        .collect()
}

fn button_names_within<S>(h: &Harness<S>, root: &Node) -> Vec<String> {
    let prefix = format!("{}/", root.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.role == "button" && !e.inert && (e.path == root.info.path || e.path.starts_with(&prefix)))
        .filter_map(|e| e.label.or(e.text))
        .collect()
}

fn any_button_within<S>(h: &Harness<S>, root: &Node, pred: impl Fn(&str) -> bool) -> Option<Node> {
    let prefix = format!("{}/", root.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.role == "button" && !e.inert && (e.path == root.info.path || e.path.starts_with(&prefix)))
        .find(|e| {
            let name = e.label.as_deref().or(e.text.as_deref()).unwrap_or("");
            pred(name)
        })
        .map(|info| Node { info })
}

fn menu_item_names<S>(h: &Harness<S>, menu: &Node) -> Vec<String> {
    let prefix = format!("{}/", menu.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.role == "menuitem" && (e.path == menu.info.path || e.path.starts_with(&prefix)))
        .filter_map(|e| e.label.or(e.text))
        .collect()
}

fn click_role<S>(h: &mut Harness<S>, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("missing {role} {name:?}"));
    h.click_node(&node);
    h.settle();
}

fn open_new_bot(h: &mut Harness<TestHost>) {
    click_role(h, "button", "New bot");
    assert!(h.by_role("dialog", "New bot").is_some(), "the New bot dialog opens");
}

fn type_name(h: &mut Harness<TestHost>, value: &str) {
    let node = h.by_role("textbox", "Name your Bot").expect("Name your Bot textbox");
    let key = node.key().to_owned();
    h.focus(&key);
    h.type_text(value);
    h.settle();
}

/// ts: a name and Return create a Bot with no job yet, a random look and Full access, then open its chat
#[test]
fn a_name_and_return_create_a_bot_with_no_job_yet_a_random_look_and_full_access_then_open_its_chat() {
    let host = TestHost::new(Some(catalog_fixture(true)));
    let mut h = mount(host);
    open_new_bot(&mut h);

    // One field: no model picker, no help field, no connections step.
    let dialog = h.by_role("dialog", "New bot").expect("New bot dialog");
    let textboxes = button_names_within_placeholder(&h, &dialog, "textbox");
    assert_eq!(textboxes, vec!["Name your Bot".to_owned()]);

    type_name(&mut h, "Ada");
    h.press("Enter");
    h.settle();

    assert_eq!(h.state().create_calls.len(), 1, "bots:create was called");
    let (bot, access) = h.state().create_calls[0].clone();
    assert_eq!(bot.name, "Ada");
    assert_eq!(bot.instructions, BOT_STARTER_INSTRUCTIONS);
    assert_eq!(bot.description, None, "the Bot writes its own description later");
    assert_eq!(access.access_mode, "full");
    assert_eq!(access.provider_id.as_deref(), Some("prov-text"));

    h.update(|host, _| complete_bot_create(host, Ok(bot_fixture("bot-9", "Ada"))));
    h.settle();
    assert_eq!(h.state().pathname, "/bots/bot-9/chat");
    assert_eq!(h.state().introduced, vec!["bot-9".to_owned()]);
}

/// TS's `getAllByRole("textbox").map(aria-label)` but for a subtree.
fn button_names_within_placeholder<S>(h: &Harness<S>, root: &Node, role: &str) -> Vec<String> {
    let prefix = format!("{}/", root.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.role == role && !e.inert && (e.path == root.info.path || e.path.starts_with(&prefix)))
        .filter_map(|e| e.label.or(e.text))
        .collect()
}

/// ts: the look picked in the dialog is the Bot's look
#[test]
fn the_look_picked_in_the_dialog_is_the_bots_look() {
    let host = TestHost::new(Some(catalog_fixture(true)));
    let mut h = mount(host);
    open_new_bot(&mut h);

    click_role(&mut h, "radio", "Coral");
    click_role(&mut h, "radio", "Hex");
    type_name(&mut h, "Ada");
    let dialog = h.by_role("dialog", "New bot").expect("New bot dialog");
    let create = any_button_within(&h, &dialog, |name| name == "Create").expect("Create button");
    h.click_node(&create);
    h.settle();

    assert_eq!(h.state().create_calls.len(), 1);
    let (bot, _) = h.state().create_calls[0].clone();
    assert_eq!(bot.avatar, BotAvatar::new(BotAvatarShape::Hex, BotAvatarColor::Coral));
    h.update(|host, _| complete_bot_create(host, Ok(bot_fixture("bot-9", "Ada"))));
    h.settle();
}

/// ts: Cancel makes nothing, and Create waits for a name
#[test]
fn cancel_makes_nothing_and_create_waits_for_a_name() {
    let host = TestHost::new(Some(catalog_fixture(true)));
    let mut h = mount(host);
    open_new_bot(&mut h);

    let dialog = h.by_role("dialog", "New bot").expect("New bot dialog");
    let create = any_button_within(&h, &dialog, |name| name == "Create").expect("Create button inside the dialog");
    let create_key = create.key().to_owned();
    assert_eq!(create_key, "bot-create-dialog-confirm");
    assert!(is_disabled(&h, &create_key), "Create is disabled without a name");

    type_name(&mut h, "Ada");
    click_role(&mut h, "button", "Cancel");
    assert!(h.by_role("dialog", "New bot").is_none(), "Cancel closes the dialog");
    assert_eq!(h.state().create_calls.len(), 0, "no bots:create call");
}

/// ts: with no AI model set up, New bot asks for one first and creates nothing
#[test]
fn with_no_ai_model_set_up_new_bot_asks_for_one_first_and_creates_nothing() {
    let host = TestHost::new(Some(catalog_fixture(false)));
    let mut h = mount(host);
    open_new_bot(&mut h);

    assert!(
        has_text(&h, "No AI model set up yet. Set one up first so your Bot can answer."),
        "the no-model notice shows"
    );
    type_name(&mut h, "Ada");
    click_role(&mut h, "button", "Set up…");
    assert_eq!(h.state().pathname, "/settings");
    assert_eq!(h.state().settings_section.as_deref(), Some("providers"));
    assert_eq!(h.state().create_calls.len(), 0, "no bots:create call");
}

/// ts: the Create menu offers New bot and Templates
#[test]
fn the_create_menu_offers_new_bot_and_templates() {
    let mut host = TestHost::new(Some(catalog_fixture(true)));
    host.bots = Vec::new();
    let mut h = mount(host);

    let trigger = h.by_role("button", "Create").expect("Create trigger");
    let trigger_key = trigger.key().to_owned();
    h.focus(&trigger_key);
    h.press("Enter");
    h.settle();
    let menu = h.all_by_role("menu").into_iter().next().expect("menu opens");
    assert_eq!(menu_item_names(&h, &menu), vec!["New bot".to_owned(), "Templates".to_owned()]);

    let templates_item = h.by_role("menuitem", "Templates").expect("Templates menu item");
    h.click_node(&templates_item);
    h.settle();
    let templates = h.by_role("dialog", "Templates").expect("Templates dialog opens");
    let list = h.by_role("list", "Templates").expect("Templates list");
    assert!(subtree_paths(&h, &templates).contains(&list.info.path));
    let labels = button_names_within(&h, &list);
    let expected: Vec<String> =
        BOT_PRESETS.iter().map(|preset| format!("{}: {}", preset.name, preset.subtitle)).collect();
    assert_eq!(labels, expected);
}

/// ts: a template's detail shows what it adds, paused, and the apps it works with; Create bot makes it and opens its chat
#[test]
fn a_templates_detail_shows_what_it_adds_paused_and_the_apps_it_works_with_create_bot_makes_it_and_opens_its_chat() {
    let host = TestHost::new(None);
    let mut h = mount(host);

    click_role(&mut h, "button", "Templates");
    assert!(h.by_role("dialog", "Templates").is_some());
    let card = h
        .all_by_role("button")
        .into_iter()
        .find(|node| node.name().is_some_and(|name| name.starts_with("Meal Planner:")))
        .expect("Meal Planner card");
    h.click_node(&card);
    h.settle();

    let detail = h.by_role("dialog", "Meal Planner").expect("Meal Planner detail dialog");
    let adds = h.by_role("region", "Adds").expect("Adds region");
    assert!(subtree_paths(&h, &detail).contains(&adds.info.path));
    assert!(any_button_within(&h, &adds, |name| name == "Instructions").is_some());
    assert!(
        any_button_within(&h, &adds, |name| name.ends_with("paused until you turn it on")).is_some(),
        "routine row says it stays paused"
    );
    let works = h.by_role("region", "Works with").expect("Works with region");
    assert!(
        h.elements().into_iter().any(|element| {
            subtree_paths(&h, &works).contains(&element.path)
                && (element.text.as_deref() == Some("Not connected")
                    || element.label.as_deref() == Some("Not connected"))
        }),
        "Works with lists an app as Not connected"
    );

    click_role(&mut h, "button", "Create bot");
    assert_eq!(h.state().preset_create_calls.len(), 1, "bots:createFromPreset was called");
    h.update(|host, _| {
        complete_create_from_preset(
            host,
            Ok(PresetCreateResult { bot: bot_fixture("bot-mp", "Meal Planner"), created: true }),
        );
    });
    h.settle();
    assert_eq!(h.state().pathname, "/bots/bot-mp/chat");
    let input = h.state().preset_create_calls[0].clone();
    let version = BOT_PRESETS.iter().find(|preset| preset.id == "meal-planner").expect("meal-planner preset").version;
    assert_eq!(input.preset_id, "meal-planner");
    assert_eq!(input.version, Some(version));
    assert_eq!(
        serde_json::to_value(&input).expect("serializes"),
        serde_json::json!({ "presetId": "meal-planner", "version": version })
    );
}

/// rust-only: a template says what its Bot may reach before it is made (`bot-templates-dialog.tsx:206-212`)
#[test]
fn a_template_says_what_its_bot_may_reach() {
    for (decision, says) in [
        (None, "Starts with Full access. You can narrow what it may reach any time in its Settings tab."),
        (Some("customize_first"), "so it starts with only its model: it can talk, nothing more"),
    ] {
        let mut catalog = catalog_fixture(true);
        catalog.notice.accepted_decision = decision.map(str::to_owned);
        let mut h = mount(TestHost::new(Some(catalog)));
        click_role(&mut h, "button", "Templates");
        h.update(|host, _| host.create_ui_mut().templates_chosen = Some("meal-planner".to_owned()));
        h.settle();
        assert!(has_text(&h, says), "{decision:?}");
    }
}

/// ts: a template whose Bot exists offers Open, which opens that Bot without making another
#[test]
fn a_template_whose_bot_exists_offers_open_which_opens_that_bot_without_making_another() {
    let mut host = TestHost::new(None);
    host.preset_bots.insert("researcher".to_owned(), "bot-r".to_owned());
    let mut h = mount(host);

    click_role(&mut h, "button", "Templates");
    assert!(h.by_role("dialog", "Templates").is_some());
    let card = h
        .all_by_role("button")
        .into_iter()
        .find(|node| node.name().is_some_and(|name| name.starts_with("Researcher:")))
        .expect("Researcher card");
    h.click_node(&card);
    h.settle();
    let detail = h.by_role("dialog", "Researcher").expect("Researcher detail dialog");
    let open = any_button_within(&h, &detail, |name| name == "Open").expect("Open button");
    h.click_node(&open);
    h.settle();
    assert_eq!(h.state().get_calls, vec!["bot-r".to_owned()]);

    h.update(|host, _| complete_open_existing(host, Ok(Some(bot_fixture("bot-r", "Researcher")))));
    h.settle();
    assert_eq!(h.state().pathname, "/bots/bot-r/chat");
    assert_eq!(h.state().preset_create_calls.len(), 0, "no bots:createFromPreset call");
}

/// ts: a detail shown from an older version of a template says it changed and opens nothing
#[test]
fn a_detail_shown_from_an_older_version_of_a_template_says_it_changed_and_opens_nothing() {
    let mut host = TestHost::new(None);
    host.presets = BOT_PRESETS
        .iter()
        .map(|preset| {
            if preset.id == "inbox-helper" {
                BotPreset { version: preset.version - 1, ..preset.clone() }
            } else {
                preset.clone()
            }
        })
        .collect();
    host.ui.templates_open = true;
    let mut h = mount_templates(host);

    let card = h
        .all_by_role("button")
        .into_iter()
        .find(|node| node.name().is_some_and(|name| name.starts_with("Inbox Helper:")))
        .expect("Inbox Helper card");
    h.click_node(&card);
    h.settle();
    click_role(&mut h, "button", "Create bot");
    assert_eq!(h.state().preset_create_calls.len(), 1);
    let input = h.state().preset_create_calls[0].clone();
    let result = match resolve_bot_preset_for_create(&input.preset_id, input.version) {
        Ok(_) => Ok(PresetCreateResult { bot: bot_fixture("bot-i", "Inbox Helper"), created: true }),
        Err(message) => Err(message),
    };
    h.update(|host, _| complete_create_from_preset(host, result));
    h.settle();
    assert!(has_text(&h, BOT_TEMPLATE_STALE_MESSAGE), "stale template message shows");
    assert_eq!(h.state().opened_chats, Vec::<String>::new(), "nothing opened");
}
