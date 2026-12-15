//! port-of: renderer/main/bots/bot-model-picker.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_access_draft::{
    BotCapabilityCatalog, BotCapabilityOption, BotModelOption, BotNoticeStatus, BotProviderOption,
};
use aiden_feature_bots::bot_model_picker::{
    BotModelPickerHost, BotModelPickerProps, BotModelPickerState, ModelPickerProvider, ProviderArtwork,
    bot_model_picker,
};
use aiden_rune_test::{Harness, Node};
use rune::{Cx, El, col};
use serde_json::Value;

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

fn catalog() -> BotCapabilityCatalog {
    let base = catalog_fixture();
    let mut providers = base.providers;
    providers.push(BotProviderOption::new(
        "prov-off",
        "Signed Out",
        false,
        vec![BotModelOption::new("model-off", "Ghost", true).supports_images(true)],
    ));
    BotCapabilityCatalog { providers, ..base }
}

struct PickerHarness {
    picker: BotModelPickerState,
    picks: Vec<String>,
    catalog: BotCapabilityCatalog,
    label: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    images_only: bool,
    recommended: Option<(String, String)>,
    disabled: bool,
    providers: Vec<ModelPickerProvider>,
}

impl BotModelPickerHost for PickerHarness {
    fn picker_state(&self) -> &BotModelPickerState {
        &self.picker
    }

    fn picker_state_mut(&mut self) -> &mut BotModelPickerState {
        &mut self.picker
    }

    fn picker_select(&mut self, provider_id: &str, model_id: &str) {
        self.picks.push(format!("{provider_id}/{model_id}"));
    }
}

fn picker_view(s: &PickerHarness, _: &mut Cx<PickerHarness>) -> El {
    let look = Look::fallback(false);
    let props = BotModelPickerProps {
        catalog: &s.catalog,
        label: &s.label,
        provider_id: s.provider_id.as_deref(),
        model_id: s.model_id.as_deref(),
        images_only: s.images_only,
        recommended: s.recommended.as_ref().map(|(provider, model)| (provider.as_str(), model.as_str())),
        disabled: s.disabled,
    };
    col().child(bot_model_picker(s, &props, &s.providers, &look.p, &look.t))
}

fn base_harness() -> PickerHarness {
    PickerHarness {
        picker: BotModelPickerState::new(),
        picks: Vec::new(),
        catalog: catalog(),
        label: "AI model".to_owned(),
        provider_id: Some("prov-text".to_owned()),
        model_id: Some("model-text".to_owned()),
        images_only: false,
        recommended: Some(("prov-text".to_owned(), "model-text".to_owned())),
        disabled: false,
        providers: Vec::new(),
    }
}

fn mount(state: PickerHarness) -> Harness<PickerHarness> {
    Harness::mount(state, picker_view, (700.0, 620.0), false)
}

fn option_starting_with<S: 'static>(h: &Harness<S>, prefix: &str) -> Option<Node> {
    h.all_by_role("option").into_iter().find(|node| node.name().is_some_and(|name| name.starts_with(prefix)))
}

fn has_text_exact<S: 'static>(h: &Harness<S>, target: &str) -> bool {
    h.elements().into_iter().filter_map(|e| e.text).any(|t| t == target)
}

fn subtree_texts<S: 'static>(h: &Harness<S>, ancestor: &Node) -> Vec<String> {
    let prefix = format!("{}/", ancestor.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.path == ancestor.info.path || e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect()
}

fn subtree_has_key<S: 'static>(h: &Harness<S>, ancestor: &Node, suffix: &str) -> bool {
    let prefix = format!("{}/", ancestor.info.path);
    h.elements().into_iter().any(|e| {
        (e.path == ancestor.info.path || e.path.starts_with(&prefix))
            && e.key.as_deref().is_some_and(|k| k == suffix || k.ends_with(&format!("/{suffix}")))
    })
}

fn subtree_has_any_provider_icon<S: 'static>(h: &Harness<S>, ancestor: &Node, same_provider_icon: bool) -> bool {
    let prefix = format!("{}/", ancestor.info.path);
    h.elements().into_iter().any(|e| {
        if !(e.path == ancestor.info.path || e.path.starts_with(&prefix)) {
            return false;
        }
        let Some(key) = e.key.as_deref() else { return false };
        if same_provider_icon {
            key.contains("provider-icon") && !key.contains("provider-icon-fallback")
        } else {
            key.contains("provider-icon")
        }
    })
}

fn states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    fn walk(v: &Value, key: &str) -> Option<Value> {
        if v.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        v.get("children").and_then(Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn within_role<S: 'static>(h: &Harness<S>, ancestor: &Node, role: &str, name: &str) -> Option<Node> {
    let prefix = format!("{}/", ancestor.info.path);
    h.all_by_role(role).into_iter().find(|n| n.info.path.starts_with(&prefix) && n.name() == Some(name))
}

/// ts: the trigger names only the model, and marks the recommended one
#[test]
fn the_trigger_names_only_the_model_and_marks_the_recommended_one() {
    let h = mount(base_harness());
    let trigger = h.by_role("button", "AI model").expect("AI model trigger");
    let content = subtree_texts(&h, &trigger).join("");
    assert!(content.contains("Writer"), "trigger shows the model: {content}");
    assert!(content.contains("Recommended"), "trigger marks the recommended model: {content}");
    assert!(
        !content.contains("Text only") && !content.contains("Reads images"),
        "trigger shows no capability label: {content}"
    );
}

/// ts: models are grouped by service; choosing one reports it and closes, unusable ones can't be chosen
#[test]
fn models_are_grouped_by_service_choosing_one_reports_it_and_closes_unusable_ones_cant_be_chosen() {
    let mut h = mount(base_harness());
    let trigger = h.by_role("button", "AI model").expect("AI model trigger");
    assert!(h.click(trigger.key()));
    h.settle();
    assert!(has_text_exact(&h, "Vision Service"));
    assert!(has_text_exact(&h, "Signed Out · Not set up"));
    let ghost = option_starting_with(&h, "Ghost").expect("Ghost option");
    assert!(states(&h, ghost.key()).iter().any(|s| s == "disabled"), "Ghost is aria-disabled");
    h.click_node(&ghost);
    h.settle();
    assert!(h.state().picks.is_empty(), "an unusable option cannot be chosen");
    let seer = option_starting_with(&h, "Seer").expect("Seer option");
    h.click_node(&seer);
    h.settle();
    assert_eq!(h.state().picks, vec!["prov-vision/model-vision".to_owned()]);
    assert!(option_starting_with(&h, "Seer").is_none());
}

/// ts: each option says whether the model reads images, and the current model is marked selected
#[test]
fn each_option_says_whether_the_model_reads_images_and_the_current_model_is_marked_selected() {
    let mut h = mount(base_harness());
    let trigger = h.by_role("button", "AI model").expect("AI model trigger");
    assert!(h.click(trigger.key()));
    h.settle();
    let writer = option_starting_with(&h, "Writer").expect("Writer option");
    let seer = option_starting_with(&h, "Seer").expect("Seer option");
    let writer_text = subtree_texts(&h, &writer).join(" ");
    let seer_text = subtree_texts(&h, &seer).join(" ");
    assert!(writer_text.contains("Text only"), "writer is text only: {writer_text}");
    assert!(seer_text.contains("Reads images"), "seer reads images: {seer_text}");
    assert!(within_role(&h, &writer, "img", "Selected").is_some(), "Writer is marked selected");
    assert!(within_role(&h, &seer, "img", "Selected").is_none(), "Seer is not selected");
}

/// ts: the photo picker lists only models that read images
#[test]
fn the_photo_picker_lists_only_models_that_read_images() {
    let state = PickerHarness {
        label: "Model for photos".to_owned(),
        images_only: true,
        provider_id: Some("prov-vision".to_owned()),
        model_id: Some("model-vision".to_owned()),
        ..base_harness()
    };
    let mut h = mount(state);
    let trigger = h.by_role("button", "Model for photos").expect("photo trigger");
    assert!(h.click(trigger.key()));
    h.settle();
    assert!(option_starting_with(&h, "Seer").is_some());
    assert!(option_starting_with(&h, "Writer").is_none());
}

/// ts: typing filters the list
#[test]
fn typing_filters_the_list() {
    let mut h = mount(base_harness());
    let trigger = h.by_role("button", "AI model").expect("AI model trigger");
    assert!(h.click(trigger.key()));
    h.settle();
    let filter = h.by_role("combobox", "Filter models").expect("Filter models combobox");
    let filter_key = filter.key().to_owned();
    h.focus(&filter_key);
    h.type_text("seer");
    h.settle();
    assert!(option_starting_with(&h, "Writer").is_none());
    assert!(option_starting_with(&h, "Seer").is_some());
}

/// ts: each model shows the same mark as the chat model picker, found from the opaque catalog by the service's name
#[test]
fn each_model_shows_the_same_mark_as_the_chat_model_picker_found_from_the_opaque_catalog_by_the_services_name() {
    let base = catalog_fixture();
    let artwork = ProviderArtwork { mime_type: "image/png".to_owned(), data_base64: "iVBORw0KGgo=".to_owned() };
    // Production Bot catalogs carry main-minted opaque ids, never provider or model ids.
    let catalog = BotCapabilityCatalog {
        providers: vec![
            BotProviderOption::new(
                "bc_provider_7f3a",
                "Anthropic",
                true,
                vec![BotModelOption::new("bc_model_19c2", "Claude Opus 4.1", true).supports_images(true)],
            ),
            BotProviderOption::new(
                "bc_provider_d041",
                "Studio Box",
                true,
                vec![BotModelOption::new("bc_model_5e8b", "Local Model", true).supports_images(false)],
            ),
            BotProviderOption::new(
                "bc_provider_aa90",
                "Twin Box",
                true,
                vec![BotModelOption::new("bc_model_0b17", "Twin Model", true).supports_images(false)],
            ),
        ],
        ..base
    };
    let state = PickerHarness {
        catalog,
        provider_id: Some("bc_provider_7f3a".to_owned()),
        model_id: Some("bc_model_19c2".to_owned()),
        recommended: None,
        providers: vec![
            ModelPickerProvider::new("anthropic", "Anthropic"),
            ModelPickerProvider::new("custom:studio", "Studio Box").with_artwork(artwork.clone()),
            // Two connections share a name, so neither can be told apart from the catalog.
            ModelPickerProvider::new("openai", "Twin Box"),
            ModelPickerProvider::new("custom:twin", "Twin Box").with_artwork(artwork),
        ],
        ..base_harness()
    };
    let mut h = mount(state);
    let trigger = h.by_role("button", "AI model").expect("AI model trigger");
    assert!(subtree_has_key(&h, &trigger, "provider-icon-claude"), "the trigger shows the Claude mark");
    assert!(h.click(trigger.key()));
    h.settle();
    let claude = option_starting_with(&h, "Claude Opus 4.1").expect("Claude option");
    let local = option_starting_with(&h, "Local Model").expect("Local Model option");
    let twin = option_starting_with(&h, "Twin Model").expect("Twin Model option");
    assert!(subtree_has_key(&h, &claude, "provider-icon-claude"), "a Claude model shows the Claude mark");
    assert!(subtree_has_key(&h, &local, "provider-icon-custom"), "a custom connection shows its picture");
    assert!(!subtree_has_any_provider_icon(&h, &twin, true), "an ambiguous name never borrows another service's mark");
    assert!(subtree_has_key(&h, &twin, "provider-icon-fallback"), "an ambiguous name keeps the neutral initial");
}
