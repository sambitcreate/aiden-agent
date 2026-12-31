//! port-of: renderer/components/settings/image-generation-settings.test.tsx

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::image_generation::{self as page, ImageGenerationRequest as Request};
use aiden_image_generation::types::{
    ImageGenerationActionResult, ImageGenerationAddCustomModelRequest, ImageGenerationErrorCode,
    ImageGenerationKeyStatus, ImageGenerationModelView, ImageGenerationProviderId as Provider,
    ImageGenerationProviderView, ImageGenerationSetModelEnabledRequest, ImageGenerationState, ImageKeySource,
    ImageModelOrigin, ImageModelRef,
};
use aiden_kernel::AppEnv;
use aiden_rune_test::Harness;
use aiden_settings_core::{SectionSet, SettingsSection};
use pretty_assertions::assert_eq;

use crate::{field, has_text, mount_shell, states, text_under, texts};

type H = Harness<FakeSettingsHost>;

const STORED: ImageGenerationKeyStatus =
    ImageGenerationKeyStatus { connected: true, source: Some(ImageKeySource::Stored) };
const ENV: ImageGenerationKeyStatus = ImageGenerationKeyStatus { connected: true, source: Some(ImageKeySource::Env) };
const NO_KEY: ImageGenerationKeyStatus = ImageGenerationKeyStatus { connected: false, source: None };

fn provider(id: Provider, key: ImageGenerationKeyStatus) -> ImageGenerationProviderView {
    ImageGenerationProviderView {
        id,
        name: id.display_name().to_owned(),
        key,
        fetched_at: None,
        fetched_count: 0,
        fetch_requires_key: id == Provider::Replicate,
    }
}

fn model(
    provider: Provider,
    id: &str,
    name: &str,
    enabled: bool,
    origin: ImageModelOrigin,
) -> ImageGenerationModelView {
    ImageGenerationModelView {
        provider,
        id: id.to_owned(),
        name: name.to_owned(),
        maker: None,
        accepts_reference_images: false,
        enabled,
        origin,
    }
}

fn curated(provider: Provider, id: &str, name: &str, enabled: bool) -> ImageGenerationModelView {
    model(provider, id, name, enabled, ImageModelOrigin::Curated)
}

fn obscure() -> ImageGenerationModelView {
    model(Provider::Fal, "fal-ai/obscure-model", "Obscure Fetched", false, ImageModelOrigin::Fetched)
}

fn base_state() -> ImageGenerationState {
    ImageGenerationState {
        providers: vec![
            provider(Provider::Openrouter, STORED),
            provider(Provider::Replicate, NO_KEY),
            provider(Provider::Fal, ENV),
        ],
        models: vec![
            ImageGenerationModelView {
                accepts_reference_images: true,
                ..curated(Provider::Openrouter, "google/gemini-3.1-flash-image", "Nano Banana 2", true)
            },
            curated(Provider::Replicate, "black-forest-labs/flux-2-pro", "FLUX.2 Pro", true),
            curated(Provider::Fal, "fal-ai/seedream/v4", "Seedream 4", true),
            obscure(),
        ],
        default_model: None,
    }
}

fn ok(state: ImageGenerationState) -> ImageGenerationActionResult {
    ImageGenerationActionResult::Ok { state }
}

fn refused(code: ImageGenerationErrorCode, message: &str) -> ImageGenerationActionResult {
    ImageGenerationActionResult::Err { code, message: message.to_owned() }
}

/// The page open with `state` read.
fn mount_with(state: ImageGenerationState) -> H {
    let mut host = FakeSettingsHost::new(SettingsSection::ImageGeneration);
    host.capabilities.ported = SectionSet::ALL;
    let mut h = mount_shell(host);
    // Tall enough to show the page whole.
    h.set_viewport((1280.0, 2400.0), 1.0);
    h.update(|s, _| assert!(page::mount(s)));
    assert_eq!(requests(&h), [Request::State]);
    answer(&mut h, 0, ok(state));
    h.update(|s, _| s.image_generation_requests.clear());
    h
}

fn mount() -> H {
    mount_with(base_state())
}

fn requests(h: &H) -> Vec<Request> {
    h.state().image_generation_requests.iter().map(|(_, request)| request.clone()).collect()
}

/// Answers the `index`th recorded request.
fn answer(h: &mut H, index: usize, result: ImageGenerationActionResult) {
    let id = h.state().image_generation_requests[index].0;
    h.update(|s, tx| page::deliver(s, id, Ok(result), tx));
    h.settle();
}

fn click(h: &mut H, key: &str) {
    assert!(h.click(key), "{key} is on screen");
    h.settle();
}

fn click_named(h: &mut H, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("no {role} named {name}: {:?}", texts(h)));
    h.click_node(&node);
    h.settle();
}

fn press(h: &mut H, chord: &str) {
    h.press(chord);
    h.settle();
}

fn fill(h: &mut H, key: &str, value: &str) {
    h.focus(key);
    h.press("mod+a");
    h.press("Backspace");
    h.type_text(value);
    h.settle();
}

fn shown(h: &H, key: &str) -> bool {
    h.by_key(key).is_some_and(|node| !node.info.exiting)
}

fn has_role(h: &H, role: &str, name: &str) -> bool {
    h.by_role(role, name).is_some_and(|node| !node.info.exiting)
}

fn under(h: &H, key: &str) -> String {
    text_under(h, &h.by_key(key).unwrap_or_else(|| panic!("{key} is on screen")))
}

fn is(h: &H, key: &str, state: &str) -> bool {
    assert!(h.by_key(key).is_some(), "{key} is on screen");
    states(h, key).iter().any(|s| s == state)
}

fn alert(h: &H) -> Option<String> {
    h.all_by_role("alert").into_iter().find_map(|node| node.name().map(str::to_owned))
}

/// The `Use …` switches, in order.
fn switches(h: &H) -> Vec<String> {
    h.all_by_role("switch").iter().filter_map(|node| node.name().map(str::to_owned)).collect()
}

fn open_setup(h: &mut H, name: &str) {
    click_named(h, "button", name);
    assert!(shown(h, page::SETUP_DIALOG_KEY), "{name} opens the dialog");
}

fn open_add_model(h: &mut H) {
    click_named(h, "button", "Add model by ID…");
    assert!(has_role(h, "dialog", "Add model by ID"));
}

fn choose_provider(h: &mut H, provider: Provider) {
    click(h, page::ADD_PROVIDER_KEY);
    click(h, &format!("{}-menu-{}", page::ADD_PROVIDER_KEY, provider.as_str()));
}

fn open_bulk(h: &mut H) {
    h.focus(page::BULK_KEY);
    press(h, "Space");
}

fn bulk_item(id: &str) -> String {
    format!("{}-menu-{id}", page::BULK_KEY)
}

fn change(provider: Provider, id: &str, enabled: bool) -> ImageGenerationSetModelEnabledRequest {
    ImageGenerationSetModelEnabledRequest { provider, id: id.to_owned(), enabled }
}

fn use_key(provider: Provider, id: &str) -> String {
    page::switch_key(&curated(provider, id, "", true))
}

/// ts: provider rows show key status and offer Set up or Manage by connection
#[test]
fn provider_rows_show_key_status_and_offer_set_up_or_manage_by_connection() {
    let h = mount();
    assert!(has_role(&h, "button", "Manage OpenRouter"));
    for status in ["Connected", "Connected via environment", "Not connected"] {
        assert!(texts(&h).iter().any(|shown| shown == status), "{status}");
    }
    assert!(has_role(&h, "button", "Set up Replicate"));
    // An environment key still counts as connected.
    assert!(has_role(&h, "button", "Manage fal"));
    // fal lists two models; the fetched one is off.
    assert!(texts(&h).iter().any(|shown| shown == "2 models · 1 on"));
    // Key and fetch controls live in the dialog, not inline on the page.
    assert!(!has_role(&h, "button", "Fetch latest OpenRouter models"));
}

/// ts: the Providers group says image and chat keys stay separate
#[test]
fn the_providers_group_says_image_and_chat_keys_stay_separate() {
    let mut h = mount();
    click_named(&mut h, "button", "About separate image keys");
    assert!(!h.all_by_role("tooltip").is_empty());
    assert!(has_text(&h, "Chat keys never make images, and image keys never run chats."));
}

/// ts: Manage opens the provider dialog with its key and model list, and closing returns focus
#[test]
fn manage_opens_the_provider_dialog_with_its_key_and_model_list_and_closing_returns_focus() {
    let mut h = mount();
    open_setup(&mut h, "Manage OpenRouter");
    let dialog = under(&h, page::SETUP_DIALOG_KEY);
    assert!(dialog.contains("OpenRouter"), "{dialog}");
    assert!(dialog.contains("encrypted on this"), "{dialog}");
    assert!(dialog.contains("Key saved"), "{dialog}");
    for name in ["Replace OpenRouter key", "Remove OpenRouter key", "Fetch latest OpenRouter models"] {
        assert!(has_role(&h, "button", name), "{name}");
    }
    // A stored key is never echoed back as a field.
    assert!(!shown(&h, page::KEY_INPUT_KEY));

    press(&mut h, "Escape");
    assert!(!shown(&h, page::SETUP_DIALOG_KEY));
    let focused = h.focused_node().expect("focus returns");
    assert_eq!(focused.name(), Some("Manage OpenRouter"));
}

/// ts: an environment key can't be removed from the dialog
#[test]
fn an_environment_key_cant_be_removed_from_the_dialog() {
    let mut h = mount();
    open_setup(&mut h, "Manage fal");
    assert!(!has_role(&h, "button", "Remove fal key"));
    assert_eq!(h.by_key(page::KEY_INPUT_KEY).expect("key field").name(), Some("fal image API key"));
}

/// ts: saving a key in the dialog sends it once, clears the field and shows the new status
#[test]
fn saving_a_key_in_the_dialog_sends_it_once_clears_the_field_and_shows_the_new_status() {
    let mut h = mount();
    open_setup(&mut h, "Set up Replicate");
    fill(&mut h, page::KEY_INPUT_KEY, "  r8_secret_token_value  ");
    // Masked while it is typed, and never printed by the request.
    assert!(!h.a11y().to_string().contains("r8_secret_token_value"));
    click_named(&mut h, "button", "Save key");
    // Pressing again while it saves sends nothing.
    h.click(page::KEY_SAVE_KEY);
    let sent = Request::SetKey { provider: Provider::Replicate, key: "r8_secret_token_value".into() };
    assert_eq!(requests(&h), std::slice::from_ref(&sent));
    assert!(!format!("{sent:?}").contains("r8_secret"));

    let mut connected = base_state();
    connected.providers[1] = provider(Provider::Replicate, STORED);
    answer(&mut h, 0, ok(connected));
    assert!(under(&h, page::SETUP_DIALOG_KEY).contains("Key saved"));
    assert!(!shown(&h, page::KEY_INPUT_KEY));
    assert!(!has_text(&h, "r8_secret_token_value"));
    // Replace opens an empty field again: there is nothing to save in it.
    click_named(&mut h, "button", "Replace Replicate key");
    assert!(shown(&h, page::KEY_INPUT_KEY));
    assert!(is(&h, page::KEY_SAVE_KEY, "disabled"));
}

/// ts: a rejected key keeps the field open and shows the reason
#[test]
fn a_rejected_key_keeps_the_field_open_and_shows_the_reason() {
    let mut h = mount();
    open_setup(&mut h, "Set up Replicate");
    fill(&mut h, page::KEY_INPUT_KEY, "short-ish");
    click_named(&mut h, "button", "Save key");
    answer(&mut h, 0, refused(ImageGenerationErrorCode::InvalidKey, "That key looks too short."));
    assert_eq!(alert(&h).as_deref(), Some("That key looks too short."));
    assert!(shown(&h, page::KEY_INPUT_KEY));
}

/// ts: removing a key asks for confirmation before calling removeKey
#[test]
fn removing_a_key_asks_for_confirmation_before_calling_remove_key() {
    let mut h = mount();
    open_setup(&mut h, "Manage OpenRouter");
    click_named(&mut h, "button", "Remove OpenRouter key");
    assert!(has_role(&h, "alertdialog", "Remove the OpenRouter image key?"));
    assert_eq!(requests(&h), []);
    click_named(&mut h, "button", "Remove key");
    assert_eq!(requests(&h), [Request::RemoveKey(Provider::Openrouter)]);

    let mut removed = base_state();
    removed.providers[0] = provider(Provider::Openrouter, NO_KEY);
    answer(&mut h, 0, ok(removed));
    // The dialog now offers a fresh key field.
    assert_eq!(h.by_key(page::KEY_INPUT_KEY).expect("key field").name(), Some("OpenRouter image API key"));
}

/// ts: Replicate's fetch needs a key; other providers fetch and report the count
#[test]
fn replicates_fetch_needs_a_key_other_providers_fetch_and_report_the_count() {
    let mut h = mount();
    open_setup(&mut h, "Set up Replicate");
    assert!(has_role(&h, "button", "Fetch latest Replicate models"));
    assert!(is(&h, page::FETCH_KEY, "disabled"));
    let described = field(&h, page::FETCH_KEY, "description").unwrap_or_default();
    assert!(described.contains("Add a Replicate key"), "{described}");
    press(&mut h, "Escape");
    assert!(!shown(&h, page::SETUP_DIALOG_KEY));

    open_setup(&mut h, "Manage OpenRouter");
    click_named(&mut h, "button", "Fetch latest OpenRouter models");
    assert_eq!(requests(&h), [Request::FetchModels(Provider::Openrouter)]);
    let mut fetched = base_state();
    fetched.providers[0].fetched_at = Some(h.state().now_ms());
    fetched.providers[0].fetched_count = 42;
    answer(&mut h, 0, ok(fetched));
    let dialog = under(&h, page::SETUP_DIALOG_KEY);
    assert!(dialog.contains("Fetched 42 models"), "{dialog}");
    assert!(dialog.contains("Last fetched now · 42 models"), "{dialog}");
}

/// ts: a failed fetch shows the provider's message inline
#[test]
fn a_failed_fetch_shows_the_providers_message_inline() {
    let mut h = mount();
    open_setup(&mut h, "Manage fal");
    click_named(&mut h, "button", "Fetch latest fal models");
    answer(&mut h, 0, refused(ImageGenerationErrorCode::NetworkError, "fal didn’t respond."));
    assert_eq!(alert(&h).as_deref(), Some("fal didn’t respond."));
}

/// ts: toggling a model calls setModelEnabled and adopts the returned state
#[test]
fn toggling_a_model_calls_set_model_enabled_and_adopts_the_returned_state() {
    let mut h = mount();
    let flux = use_key(Provider::Replicate, "black-forest-labs/flux-2-pro");
    assert!(is(&h, &flux, "checked"));
    click_named(&mut h, "switch", "Use FLUX.2 Pro");
    assert_eq!(
        requests(&h),
        [Request::SetModelEnabled(change(Provider::Replicate, "black-forest-labs/flux-2-pro", false))]
    );
    let mut toggled = base_state();
    toggled.models[1].enabled = false;
    answer(&mut h, 0, ok(toggled));
    assert!(!is(&h, &flux, "checked"));
}

/// ts: search and the provider filter narrow the rows; fetched models that are off stay hidden until searched
#[test]
fn search_and_the_provider_filter_narrow_the_rows() {
    let mut h = mount();
    assert!(has_role(&h, "list", "Image models"));
    assert_eq!(switches(&h), ["Use Nano Banana 2", "Use FLUX.2 Pro", "Use Seedream 4"]);
    assert!(has_text(&h, "1 more from Fetch latest is off"));
    assert!(under(&h, page::LIST_KEY).contains("Reference images"));
    assert_eq!(h.by_key(page::SEARCH_INPUT_KEY).expect("search field").name(), Some("Search image models"));

    fill(&mut h, page::SEARCH_INPUT_KEY, "obscure");
    assert_eq!(switches(&h), ["Use Obscure Fetched"]);

    fill(&mut h, page::SEARCH_INPUT_KEY, "");
    click_named(&mut h, "button", "fal");
    assert_eq!(switches(&h), ["Use Seedream 4"]);

    fill(&mut h, page::SEARCH_INPUT_KEY, "nothing-like-this");
    assert!(has_text(&h, "No image models match “nothing-like-this”."));
}

/// ts: adding a model by ID keeps the dialog open on the main process's error
#[test]
fn adding_a_model_by_id_keeps_the_dialog_open_on_the_main_processs_error() {
    let mut h = mount();
    open_add_model(&mut h);
    fill(&mut h, page::ADD_ID_KEY, "not-a-model");
    click_named(&mut h, "button", "Add model");
    let sent = ImageGenerationAddCustomModelRequest::new(Provider::Openrouter, "not-a-model".to_owned());
    assert_eq!(requests(&h), [Request::AddCustomModel(sent)]);
    let reason = "Enter an OpenRouter model id such as vendor/model.";
    answer(&mut h, 0, refused(ImageGenerationErrorCode::InvalidRequest, reason));
    assert_eq!(alert(&h).as_deref(), Some(reason));
    assert_eq!(super::described(&h, page::ADD_ID_KEY), reason);
    assert!(has_role(&h, "dialog", "Add model by ID"));
    assert!(under(&h, page::ADD_ID_KEY).contains("not-a-model"));
    assert_eq!(h.focused_node().expect("a focused field").name(), Some("Model ID"));
    // Editing the refused ID clears its error.
    h.type_text("x");
    h.settle();
    assert_eq!(alert(&h), None);
}

/// ts: the page keeps its model form behind the button until asked for
#[test]
fn the_page_keeps_its_model_form_behind_the_button_until_asked_for() {
    let mut h = mount();
    assert!(has_role(&h, "button", "Add model by ID…"));
    assert!(!shown(&h, page::ADD_ID_KEY));
    open_add_model(&mut h);
    let confirm = format!("{}-confirm", page::ADD_DIALOG_KEY);
    assert!(is(&h, &confirm, "disabled"));
    assert_eq!(super::described(&h, &confirm), "Enter a model ID to add this model.");
    // Enter in any of its fields adds the model once the ID is there.
    h.click(page::ADD_NAME_KEY);
    press(&mut h, "Enter");
    assert!(requests(&h).is_empty());
    fill(&mut h, page::ADD_ID_KEY, "vendor/model");
    h.click(page::ADD_NAME_KEY);
    press(&mut h, "Enter");
    assert_eq!(requests(&h).len(), 1);
}

/// ts: each provider offers its own fields, and an added model closes the dialog
#[test]
fn each_provider_offers_its_own_fields_and_an_added_model_closes_the_dialog() {
    let mut h = mount();
    open_add_model(&mut h);
    assert!(has_role(&h, "switch", "Takes reference images"));
    assert!(!shown(&h, page::ADD_ENDPOINT_KEY));

    choose_provider(&mut h, Provider::Replicate);
    assert!(!has_role(&h, "switch", "Takes reference images"));
    assert_eq!(h.by_key(page::ADD_REFERENCE_KEY).expect("reference input").name(), Some("Reference image input"));

    choose_provider(&mut h, Provider::Fal);
    // fal asks which input takes references only once there is an edit endpoint to send them to.
    assert!(!shown(&h, page::ADD_REFERENCE_KEY));
    fill(&mut h, page::ADD_ID_KEY, "fal-ai/new");
    fill(&mut h, page::ADD_NAME_KEY, "New");
    fill(&mut h, page::ADD_ENDPOINT_KEY, "fal-ai/new/edit");
    assert!(shown(&h, page::ADD_REFERENCE_KEY));

    click_named(&mut h, "button", "Add model");
    let mut sent = ImageGenerationAddCustomModelRequest::new(Provider::Fal, "fal-ai/new".to_owned());
    sent.name = Some("New".into());
    sent.edit_endpoint = Some("fal-ai/new/edit".into());
    assert_eq!(requests(&h), [Request::AddCustomModel(sent)]);
    answer(&mut h, 0, ok(base_state()));
    assert!(!has_role(&h, "dialog", "Add model by ID"));

    // A second visit starts from an empty form.
    open_add_model(&mut h);
    assert!(!under(&h, page::ADD_ID_KEY).contains("fal-ai/new"));
    assert!(is(&h, &format!("{}-confirm", page::ADD_DIALOG_KEY), "disabled"));
}

/// ts: custom models can be removed from their row
#[test]
fn custom_models_can_be_removed_from_their_row() {
    let mut state = base_state();
    state.models.push(model(Provider::Openrouter, "acme/painter", "Painter", true, ImageModelOrigin::Custom));
    let mut h = mount_with(state);
    assert!(has_text(&h, "Added by you"));
    click_named(&mut h, "button", "Remove Painter");
    let painter = ImageModelRef { provider: Provider::Openrouter, id: "acme/painter".into() };
    assert_eq!(requests(&h), [Request::RemoveCustomModel(painter)]);
    answer(&mut h, 0, ok(base_state()));
    assert!(!has_role(&h, "switch", "Use Painter"));
}

/// ts: a running fetch locks only that provider's fetch, not its key controls or other providers
#[test]
fn a_running_fetch_locks_only_that_providers_fetch() {
    let mut h = mount();
    open_setup(&mut h, "Manage OpenRouter");
    click_named(&mut h, "button", "Fetch latest OpenRouter models");
    assert!(under(&h, page::SETUP_DIALOG_KEY).contains("Fetching…"));
    assert!(is(&h, page::FETCH_KEY, "disabled"));
    assert!(!is(&h, page::KEY_REPLACE_KEY, "disabled"));
    assert!(!is(&h, page::KEY_REMOVE_KEY, "disabled"));
    // A second click on the running fetch is not a second request.
    h.click(page::FETCH_KEY);
    h.settle();

    press(&mut h, "Escape");
    assert!(!shown(&h, page::SETUP_DIALOG_KEY));
    open_setup(&mut h, "Manage fal");
    assert!(!is(&h, page::FETCH_KEY, "disabled"));
    click_named(&mut h, "button", "Fetch latest fal models");
    assert_eq!(requests(&h), [Request::FetchModels(Provider::Openrouter), Request::FetchModels(Provider::Fal)]);
    answer(&mut h, 1, ok(base_state()));
    answer(&mut h, 0, ok(base_state()));
    // They overlapped, so a fresh read settles the page.
    assert_eq!(requests(&h).last(), Some(&Request::State));
}

/// ts: Turn on all listed sends exactly the filtered rows that change, in one call
#[test]
fn turn_on_all_listed_sends_exactly_the_filtered_rows_that_change_in_one_call() {
    let mut state = base_state();
    state.models = vec![
        curated(Provider::Openrouter, "google/gemini-3.1-flash-image", "Nano Banana 2", false),
        curated(Provider::Fal, "fal-ai/seedream/v4", "Seedream 4", false),
        curated(Provider::Fal, "fal-ai/flux/schnell", "FLUX Schnell", true),
        model(Provider::Fal, "fal-ai/recraft", "Recraft", false, ImageModelOrigin::Custom),
        obscure(),
    ];
    let mut h = mount_with(state.clone());
    click_named(&mut h, "button", "fal");
    open_bulk(&mut h);
    click(&mut h, &bulk_item("on"));
    // Only fal rows that are listed (the hidden fetched one is not) and currently off.
    assert_eq!(
        requests(&h),
        [Request::SetModelsEnabled(vec![
            change(Provider::Fal, "fal-ai/seedream/v4", true),
            change(Provider::Fal, "fal-ai/recraft", true),
        ])]
    );
    answer(&mut h, 0, ok(state));
    assert!(has_text(&h, "Turned on 2 models."));
    assert_eq!(requests(&h).len(), 1);
}

/// ts: Only providers with a key turns on connected providers' rows and turns off the rest
#[test]
fn only_providers_with_a_key_turns_on_connected_providers_rows_and_turns_off_the_rest() {
    let mut state = base_state();
    state.models = vec![
        curated(Provider::Openrouter, "google/gemini-3.1-flash-image", "Nano Banana 2", false),
        curated(Provider::Replicate, "black-forest-labs/flux-2-pro", "FLUX.2 Pro", true),
        curated(Provider::Replicate, "google/imagen-4-fast", "Imagen 4 Fast", false),
        curated(Provider::Fal, "fal-ai/seedream/v4", "Seedream 4", true),
    ];
    let mut h = mount_with(state.clone());
    open_bulk(&mut h);
    click(&mut h, &bulk_item("keyed"));
    assert_eq!(
        requests(&h),
        [Request::SetModelsEnabled(vec![
            change(Provider::Openrouter, "google/gemini-3.1-flash-image", true),
            change(Provider::Replicate, "black-forest-labs/flux-2-pro", false),
        ])]
    );
    answer(&mut h, 0, ok(state));
    assert!(has_text(&h, "Turned on 1 model and turned off 1 model."));
}

/// ts: bulk items that would change nothing are disabled
#[test]
fn bulk_items_that_would_change_nothing_are_disabled() {
    let mut h = mount();
    // Every listed model in the base state is already on.
    open_bulk(&mut h);
    assert!(is(&h, &bulk_item("on"), "disabled"));
    assert!(!is(&h, &bulk_item("off"), "disabled"));
}

/// ts: switching two different models in quick succession sends both changes
#[test]
fn switching_two_different_models_in_quick_succession_sends_both_changes() {
    let mut h = mount();
    click_named(&mut h, "switch", "Use FLUX.2 Pro");
    click_named(&mut h, "switch", "Use Seedream 4");
    assert_eq!(
        requests(&h),
        [
            Request::SetModelEnabled(change(Provider::Replicate, "black-forest-labs/flux-2-pro", false)),
            Request::SetModelEnabled(change(Provider::Fal, "fal-ai/seedream/v4", false)),
        ]
    );
    answer(&mut h, 0, ok(base_state()));
    answer(&mut h, 1, ok(base_state()));
}
