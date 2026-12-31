//! port-of: renderer/lib/model-picker-data.test.ts

use std::collections::{BTreeMap, HashMap};

use aiden_json::{Value, json};
use aiden_provider_prefs::model_picker_data::{
    ExplicitModelSelection, InfoByProvider, ModelEntry, also_via_label, also_via_providers,
    create_chat_model_providers, create_model_entries, create_model_entries_from, decode_selection, encode_selection,
    model_identity_key, model_info_by_value, model_siblings, order_model_entries, parse_model, recent_models_for_list,
    resolve_explicit_model_selection, visible_model_entries,
};
use aiden_provider_prefs::types::{ModelInfo, Provider, ProviderModelMetadata};
use aiden_shared::model_visibility::{
    MAX_HIDDEN_MODELS_PER_PROVIDER, first_visible_model_for_provider, hide_all_provider_models, hides_future_models,
    is_model_hidden, normalize_hidden_models_by_provider, remap_hidden_model_provider, reveal_future_provider_models,
    with_model_visibility, without_provider_visibility,
};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| (*s).to_owned()).collect()
}

fn obj(value: Option<aiden_json::Object>) -> Option<Value> {
    value.map(Value::Object)
}

/// ts: new defaults skip hidden preferred models while explicit execution stays separate
#[test]
fn new_defaults_skip_hidden_preferred_models_while_explicit_execution_stays_separate() {
    let models = strings(&["gemini-pro", "gemini-flash"]);
    assert_eq!(
        first_visible_model_for_provider(
            Some(&json!({ "google": ["gemini-pro"] })),
            "google",
            &models,
            &[Some("gemini-pro")]
        ),
        Some("gemini-flash")
    );
    assert_eq!(
        first_visible_model_for_provider(
            Some(&json!({ "google": ["gemini-pro", "gemini-flash"] })),
            "google",
            &models,
            &[]
        ),
        None
    );
}

/// ts: model visibility normalizes invalid, duplicate, and empty entries
#[test]
fn model_visibility_normalizes_invalid_duplicate_and_empty_entries() {
    let normalized = normalize_hidden_models_by_provider(Some(&json!({
        "google": ["gemini-pro", "gemini-pro", " gemini-flash", 3],
        "empty": [],
        "": ["model"],
    })));
    assert_eq!(
        obj(normalized),
        Some(json!({ "google": { "defaultVisibility": "shown", "exceptions": ["gemini-pro"] } }))
    );
    assert_eq!(normalize_hidden_models_by_provider(Some(&json!({}))), None);
}

/// ts: model visibility toggles one model without dropping other preferences
#[test]
fn model_visibility_toggles_one_model_without_dropping_other_preferences() {
    let mut hidden = obj(with_model_visibility(None, "google", "gemini-pro", true).unwrap());
    hidden = obj(with_model_visibility(hidden.as_ref(), "anthropic", "claude-sonnet", true).unwrap());
    hidden = obj(with_model_visibility(hidden.as_ref(), "google", "gemini-flash", true).unwrap());
    hidden = obj(with_model_visibility(hidden.as_ref(), "google", "gemini-pro", false).unwrap());

    assert!(!is_model_hidden(hidden.as_ref(), "google", "gemini-pro"));
    assert!(is_model_hidden(hidden.as_ref(), "google", "gemini-flash"));
    assert!(is_model_hidden(hidden.as_ref(), "anthropic", "claude-sonnet"));
}

/// ts: hide all hides the provider's models today; a model it adds later shows
#[test]
fn hide_all_hides_the_providers_models_today_a_model_it_adds_later_shows() {
    let mut hidden = obj(hide_all_provider_models(None, "google", &strings(&["gemini-pro", "gemini-flash"])).unwrap());
    assert!(is_model_hidden(hidden.as_ref(), "google", "gemini-pro"));
    assert!(is_model_hidden(hidden.as_ref(), "google", "gemini-flash"));
    assert!(!is_model_hidden(hidden.as_ref(), "google", "gemini-new"));
    assert!(!hides_future_models(hidden.as_ref()));
    // Showing one and hiding it again stays reversible.
    hidden = obj(with_model_visibility(hidden.as_ref(), "google", "gemini-pro", false).unwrap());
    assert!(!is_model_hidden(hidden.as_ref(), "google", "gemini-pro"));
    assert!(is_model_hidden(hidden.as_ref(), "google", "gemini-flash"));
    hidden = obj(with_model_visibility(hidden.as_ref(), "google", "gemini-pro", true).unwrap());
    assert!(is_model_hidden(hidden.as_ref(), "google", "gemini-pro"));
    assert!(!is_model_hidden(hidden.as_ref(), "google", "gemini-new"));
}

/// ts: hide all on a catalog too large to list hides later models too
#[test]
fn hide_all_on_a_catalog_too_large_to_list_hides_later_models_too() {
    let models: Vec<String> = (0..=MAX_HIDDEN_MODELS_PER_PROVIDER).map(|i| format!("model-{i}")).collect();
    let hidden = obj(hide_all_provider_models(None, "gateway", &models).unwrap());
    assert!(is_model_hidden(hidden.as_ref(), "gateway", "model-0"));
    assert!(is_model_hidden(hidden.as_ref(), "gateway", "model-later"));
    assert!(hides_future_models(hidden.as_ref()));
}

/// ts: an earlier hide all keeps today's choices and lets later models show
#[test]
fn an_earlier_hide_all_keeps_todays_choices_and_lets_later_models_show() {
    // The old rule: hide everything Google lists, apart from one shown model.
    let earlier = json!({
        "google": { "defaultVisibility": "hidden", "exceptions": ["gemini-pro"] },
        "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-old"] },
        "removed": { "defaultVisibility": "hidden", "exceptions": [] },
        "loading": { "defaultVisibility": "hidden", "exceptions": [] },
    });
    assert!(hides_future_models(Some(&earlier)));
    let lists: HashMap<String, Vec<String>> = [
        ("google".to_owned(), strings(&["gemini-pro", "gemini-flash", "gemini-lite"])),
        ("anthropic".to_owned(), strings(&["claude-old", "claude-new"])),
        ("loading".to_owned(), Vec::new()),
    ]
    .into_iter()
    .collect();
    let next = obj(reveal_future_provider_models(Some(&earlier), &lists));
    for (provider_id, model_id, hidden_now) in [
        ("google", "gemini-pro", false),
        ("google", "gemini-flash", true),
        ("google", "gemini-lite", true),
        ("anthropic", "claude-old", true),
        ("anthropic", "claude-new", false),
    ] {
        assert_eq!(
            is_model_hidden(next.as_ref(), provider_id, model_id),
            hidden_now,
            "{provider_id}/{model_id} as before"
        );
    }
    // A model Google adds after the change shows.
    assert!(!is_model_hidden(next.as_ref(), "google", "gemini-next"));
    // With no current list, a provider keeps its rule.
    assert!(is_model_hidden(next.as_ref(), "removed", "anything"));
    // An empty list can't show what is hidden today, so nothing is revealed.
    assert!(is_model_hidden(next.as_ref(), "loading", "anything"));
    // Nothing left to change: no write.
    let settled = json!({ "google": { "defaultVisibility": "shown", "exceptions": ["gemini-flash"] } });
    let lists: HashMap<String, Vec<String>> = [("google".to_owned(), strings(&["gemini-flash"]))].into_iter().collect();
    assert_eq!(reveal_future_provider_models(Some(&settled), &lists), None);
}

/// ts: provider removal and identity migration keep visibility scoped correctly
#[test]
fn provider_removal_and_identity_migration_keep_visibility_scoped_correctly() {
    let hidden = json!({ "old": ["alpha", "beta"], "target": ["beta", "gamma"], "keep": ["delta"] });
    let remapped = obj(remap_hidden_model_provider(Some(&hidden), "old", "target")).unwrap();
    aiden_testkit::assert_json_eq(
        &remapped,
        &json!({
            "keep": { "defaultVisibility": "shown", "exceptions": ["delta"] },
            "target": { "defaultVisibility": "shown", "exceptions": ["alpha", "beta", "gamma"] },
        }),
    );
    let without = obj(without_provider_visibility(Some(&hidden), "old")).unwrap();
    aiden_testkit::assert_json_eq(
        &without,
        &json!({
            "keep": { "defaultVisibility": "shown", "exceptions": ["delta"] },
            "target": { "defaultVisibility": "shown", "exceptions": ["beta", "gamma"] },
        }),
    );
}

fn provider(id: &str, label: &str, models: &[&str]) -> Provider {
    Provider {
        id: id.into(),
        label: label.into(),
        kind: "openai".into(),
        base_url: "https://example.test/v1".into(),
        models: strings(models),
        needs_key: false,
        has_key: true,
        ..Provider::default()
    }
}

fn local(models: &[&str]) -> Provider {
    Provider { base_url: "http://127.0.0.1:1234/v1".into(), ..provider("local", "Local", models) }
}

fn with_metadata(mut provider: Provider, rows: &[(&str, &str, &str)]) -> Provider {
    let mut metadata = BTreeMap::new();
    for (model, source, model_type) in rows {
        metadata.insert(
            (*model).to_owned(),
            ProviderModelMetadata { model_type: Some((*model_type).to_owned()), ..ProviderModelMetadata::new(source) },
        );
    }
    provider.model_metadata = Some(metadata);
    provider
}

fn entry(value: &str) -> ModelEntry {
    ModelEntry {
        value: value.into(),
        provider_id: "test".into(),
        model: value.into(),
        label: value.into(),
        format: None,
        provider_label: "Test".into(),
        provider_artwork: None,
        is_local: false,
        info: None,
    }
}

fn values(entries: &[ModelEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.value.as_str()).collect()
}

fn models_of(entries: &[ModelEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.model.as_str()).collect()
}

fn no_info() -> HashMap<String, ModelInfo> {
    HashMap::new()
}

fn catalog(provider_id: &str, rows: &[(&str, &str)]) -> InfoByProvider {
    let mut by_model = HashMap::new();
    for (model, model_type) in rows {
        by_model.insert(
            (*model).to_owned(),
            ModelInfo { model_type: Some((*model_type).to_owned()), ..ModelInfo::new(model, "models-dev", true) },
        );
    }
    [(provider_id.to_owned(), by_model)].into_iter().collect()
}

fn chat_models(providers: &[Provider], info: &InfoByProvider) -> Vec<String> {
    create_chat_model_providers(providers, info).into_iter().flat_map(|c| c.models).collect()
}

/// ts: picker entries omit hidden models without mutating the full catalog
#[test]
fn picker_entries_omit_hidden_models_without_mutating_the_full_catalog() {
    let entries = create_model_entries(&[provider("google", "Google", &["gemini-pro", "gemini-flash"])], &no_info());
    let visible = visible_model_entries(&entries, Some(&json!({ "google": ["gemini-pro"] })));
    assert_eq!(models_of(&visible), ["gemini-flash"]);
    assert_eq!(models_of(&entries), ["gemini-pro", "gemini-flash"]);
}

/// ts: selection encoding preserves model ids and format parsing isolates quantization
#[test]
fn selection_encoding_preserves_model_ids_and_format_parsing_isolates_quantization() {
    let encoded = encode_selection("local", "org/model::variant");
    assert_eq!(decode_selection(&encoded), ExplicitModelSelection::new("local", "org/model::variant"));
    assert_eq!(parse_model("qwen2.5-coder-32b Q4_K_M"), ("qwen2.5-coder-32b".to_owned(), Some("Q4_K_M".to_owned())));
    assert_eq!(parse_model("gpt-4.1"), ("gpt-4.1".to_owned(), None));
}

/// ts: entry creation includes every usable model, keeps hosted providers first, and pins lead the list
#[test]
fn entry_creation_includes_every_usable_model_keeps_hosted_providers_first_and_pins_lead_the_list() {
    let providers = [
        local(&["local-a", "local-b"]),
        provider("hosted", "Hosted", &["cloud-a"]),
        Provider { needs_key: true, has_key: false, ..provider("locked", "Locked", &["hidden"]) },
    ];
    let entries = create_model_entries(&providers, &no_info());
    assert_eq!(values(&entries), ["hosted::cloud-a", "local::local-a", "local::local-b"]);
    assert_eq!(
        values(&order_model_entries(&entries, &strings(&["local::local-b", "stale::model"]))),
        ["local::local-b", "hosted::cloud-a", "local::local-a"]
    );
}

/// ts: recent rows are up to three visible models in recency order, skipping the current and pinned models
#[test]
fn recent_rows_are_up_to_three_visible_models_in_recency_order_skipping_the_current_and_pinned_models() {
    let entries: Vec<ModelEntry> = ["a", "b", "c", "d", "e", "f"].iter().map(|v| entry(&format!("p::{v}"))).collect();
    let recent = strings(&["p::e", "p::a", "p::gone", "p::b", "p::c", "p::d"]);
    // The current model, a pinned model and a model no longer visible are skipped,
    // and the slots they leave are filled by older visible history.
    assert_eq!(
        values(&recent_models_for_list(&entries, &recent, "p::a", &strings(&["p::b"]))),
        ["p::e", "p::c", "p::d"]
    );
    assert!(recent_models_for_list(&entries, &[], "", &[]).is_empty());
    assert!(recent_models_for_list(&entries, &strings(&["p::a"]), "p::a", &[]).is_empty());
}

/// ts: stale embedding ids stay out of the picker
#[test]
fn stale_embedding_ids_stay_out_of_the_picker() {
    let local =
        with_metadata(local(&["chat", "embed"]), &[("chat", "lmstudio", "llm"), ("embed", "lmstudio", "embedding")]);
    let hosted = provider("hosted", "Hosted", &["cloud"]);
    assert_eq!(values(&create_model_entries(&[local, hosted], &no_info())), ["hosted::cloud", "local::chat"]);
}

/// ts: embedding-like ids stay out when stale discovery metadata is unavailable
#[test]
fn embedding_like_ids_stay_out_when_stale_discovery_metadata_is_unavailable() {
    let local = local(&["chat-model", "text-embedding-nomic-embed-text-v1.5"]);
    assert_eq!(models_of(&create_model_entries(&[local], &no_info())), ["chat-model"]);
}

/// ts: known embedding families stay out without excluding harmless similar chat ids
#[test]
fn known_embedding_families_stay_out_without_excluding_harmless_similar_chat_ids() {
    let local = local(&[
        "intfloat/multilingual-e5-large-instruct",
        "baai/bge-m3",
        "thenlper/gte-large",
        "nvidia--llama-3.2-nv-embedqa-1b",
        "nvidia/nv-embedcode-7b-v1",
        "all-mini-lm-l6-v2",
        "multi-qa-mpnet-base-dot-v1",
        "hkunlp/instructor-large",
        "acme/bgeography-e5x-chat",
    ]);
    assert_eq!(chat_models(&[local], &HashMap::new()), ["acme/bgeography-e5x-chat"]);
}

/// ts: rerank-only models stay out while authoritative chat classifications override names
#[test]
fn rerank_only_models_stay_out_while_authoritative_chat_classifications_override_names() {
    let local = with_metadata(
        provider(
            "local",
            "Local",
            &[
                "voyage/rerank-2.5-lite",
                "qwen3-reranker-4b",
                "rerank-discussion-chat",
                "opaque-score-v1",
                "ordinary-chat",
            ],
        ),
        &[("rerank-discussion-chat", "provider", "llm"), ("opaque-score-v1", "provider", "reranker")],
    );
    let info = catalog("local", &[("qwen3-reranker-4b", "reranker"), ("rerank-discussion-chat", "llm")]);
    assert_eq!(chat_models(&[local], &info), ["rerank-discussion-chat", "ordinary-chat"]);
}

/// ts: catalog details stay with the provider that answered for a shared model id
#[test]
fn catalog_details_stay_with_the_provider_that_answered_for_a_shared_model_id() {
    let hosted = provider("hosted", "Hosted", &["shared-model", "plain-model"]);
    let local = provider("local", "Local", &["shared-model"]);
    let mut answers = HashMap::new();
    answers.insert(
        "shared-model".to_owned(),
        ModelInfo { name: Some("Shared Model Pro".into()), ..ModelInfo::new("shared-model", "models-dev", true) },
    );
    // A stale answer for a model the provider no longer lists adds nothing.
    answers.insert("retired-model".to_owned(), ModelInfo::new("retired-model", "models-dev", true));
    let info: InfoByProvider = [("hosted".to_owned(), answers)].into_iter().collect();
    let providers = [hosted, local];
    let by_value = model_info_by_value(&providers, &info);
    assert!(!by_value.contains_key("hosted::retired-model"));
    let entries = create_model_entries(&providers, &by_value);
    assert_eq!(create_model_entries_from(&providers, &info), entries, "reading the answers in place changes nothing");
    let rows: Vec<(&str, bool)> =
        entries.iter().map(|e| (e.value.as_str(), e.info.as_ref().is_some_and(|i| i.matched))).collect();
    assert_eq!(rows, [("hosted::shared-model", true), ("hosted::plain-model", false), ("local::shared-model", false)]);
}

/// ts: offline catalog types close embedding ids that have no reliable name marker
#[test]
fn offline_catalog_types_close_embedding_ids_that_have_no_reliable_name_marker() {
    let local = provider("local", "Local", &["all-mini-lm-l6-v2", "multi-qa-mpnet-base-dot-v1", "ordinary-chat"]);
    let info = catalog("local", &[("all-mini-lm-l6-v2", "embedding"), ("multi-qa-mpnet-base-dot-v1", "embedding")]);
    assert_eq!(chat_models(&[local], &info), ["ordinary-chat"]);
}

/// ts: authoritative LLM types override heuristics while any non-chat type fails closed
#[test]
fn authoritative_llm_types_override_heuristics_while_any_non_chat_type_fails_closed() {
    let local = with_metadata(
        provider(
            "local",
            "Local",
            &[
                "ordinary-embedding-discussion-chat",
                "acme/gte-chat",
                "conflicting-catalog",
                "conflicting-provider",
                "conflicting-reranker",
                "conflicting-media",
            ],
        ),
        &[
            ("ordinary-embedding-discussion-chat", "provider", "llm"),
            ("acme/gte-chat", "provider", "llm"),
            ("conflicting-catalog", "provider", "llm"),
            ("conflicting-provider", "provider", "embedding"),
            ("conflicting-reranker", "provider", "llm"),
            ("conflicting-media", "provider", "llm"),
        ],
    );
    let info = catalog(
        "local",
        &[
            ("ordinary-embedding-discussion-chat", "llm"),
            ("acme/gte-chat", "llm"),
            ("conflicting-catalog", "embedding"),
            ("conflicting-provider", "llm"),
            ("conflicting-reranker", "reranker"),
            ("conflicting-media", "image"),
        ],
    );
    assert_eq!(chat_models(&[local], &info), ["ordinary-embedding-discussion-chat", "acme/gte-chat"]);
}

/// rust-only: a case main had until v0.75.0, "face-generation selection excludes embeddings and never reroutes stale providers"
#[test]
fn face_generation_selection_excludes_embeddings_and_never_reroutes_stale_providers() {
    let local = Provider {
        default_model: Some("text-embedding-private".into()),
        ..with_metadata(
            provider("local", "Local", &["chat", "text-embedding-private"]),
            &[("chat", "provider", "llm"), ("text-embedding-private", "provider", "embedding")],
        )
    };
    let hosted = provider("hosted", "Hosted", &["cloud-chat"]);
    let choices = create_chat_model_providers(&[local, hosted], &HashMap::new());
    let shape: Vec<(&str, Vec<String>)> = choices.iter().map(|c| (c.provider.id.as_str(), c.models.clone())).collect();
    assert_eq!(shape, [("local", strings(&["chat"])), ("hosted", strings(&["cloud-chat"]))]);
    assert_eq!(
        resolve_explicit_model_selection(&ExplicitModelSelection::default(), &choices),
        ExplicitModelSelection::new("local", "chat")
    );
    assert_eq!(
        resolve_explicit_model_selection(&ExplicitModelSelection::new("removed-local", "private-chat"), &choices),
        ExplicitModelSelection::default()
    );
    assert_eq!(
        resolve_explicit_model_selection(&ExplicitModelSelection::new("local", "text-embedding-private"), &choices),
        ExplicitModelSelection::new("local", "")
    );
}

fn route_entry(provider_id: &str, provider_label: &str, model: &str, canonical_model_id: Option<&str>) -> ModelEntry {
    ModelEntry {
        value: encode_selection(provider_id, model),
        provider_id: provider_id.into(),
        model: model.into(),
        label: model.into(),
        format: None,
        provider_label: provider_label.into(),
        provider_artwork: None,
        is_local: false,
        info: canonical_model_id.map(|canonical| ModelInfo {
            canonical_model_id: Some(canonical.into()),
            ..ModelInfo::new(model, "models-dev", true)
        }),
    }
}

fn sibling_labels(siblings: &BTreeMap<String, Vec<ModelEntry>>, of: &ModelEntry) -> Option<Vec<String>> {
    siblings.get(&of.value).map(|list| list.iter().map(|e| e.provider_label.clone()).collect())
}

fn sibling_values(siblings: &BTreeMap<String, Vec<ModelEntry>>, of: &ModelEntry) -> Option<Vec<String>> {
    siblings.get(&of.value).map(|list| list.iter().map(|e| e.value.clone()).collect())
}

/// ts: model identity is the leaf of the catalog's canonical id, else of the model id
#[test]
fn model_identity_is_the_leaf_of_the_catalogs_canonical_id_else_of_the_model_id() {
    assert_eq!(
        model_identity_key(&route_entry("openrouter", "OpenRouter", "openai/gpt-4o-latest", Some("OpenAI/GPT-4o"))),
        "gpt-4o"
    );
    // Without a canonical id the text after the last slash is the identity, date stamp kept.
    assert_eq!(
        model_identity_key(&route_entry("router", "Router", "vendor/Claude-Sonnet-4-20250514", None)),
        "claude-sonnet-4-20250514"
    );
    assert_eq!(model_identity_key(&route_entry("openai", "OpenAI", "gpt-4o", None)), "gpt-4o");
}

/// ts: model siblings link other routes to the same model, never the entry itself
#[test]
fn model_siblings_link_other_routes_to_the_same_model_never_the_entry_itself() {
    let direct = route_entry("openai", "OpenAI", "gpt-4o", None);
    let routed = route_entry("openrouter", "OpenRouter", "openai/GPT-4o", None);
    let dated = route_entry("azure", "Azure", "gpt-4o-2024-08-06", None);
    let loner = route_entry("anthropic", "Anthropic", "claude-sonnet-4", None);
    let siblings = model_siblings(&[direct.clone(), routed.clone(), dated.clone(), loner.clone()]);
    assert_eq!(sibling_values(&siblings, &direct), Some(vec![routed.value.clone()]));
    assert_eq!(sibling_values(&siblings, &routed), Some(vec![direct.value.clone()]));
    // A different date stamp is a different model, and entries without a sibling are absent.
    assert!(!siblings.contains_key(&dated.value));
    assert!(!siblings.contains_key(&loner.value));
}

/// ts: a canonical id links routes whose ids differ, including an uncatalogued route
#[test]
fn a_canonical_id_links_routes_whose_ids_differ_including_an_uncatalogued_route() {
    let vendor = route_entry("acme", "Acme", "acme-large-v2", Some("acme/large-2"));
    let router = route_entry("openrouter", "OpenRouter", "acme/large-2-preview", Some("acme/large-2"));
    // No catalog row: its leaf ("large-2") matches the canonical id's leaf.
    let custom = route_entry("custom", "Custom", "acme/large-2", None);
    let siblings = model_siblings(&[vendor.clone(), router, custom.clone()]);
    assert_eq!(sibling_labels(&siblings, &vendor), Some(strings(&["OpenRouter", "Custom"])));
    assert_eq!(sibling_labels(&siblings, &custom), Some(strings(&["Acme", "OpenRouter"])));
}

/// ts: a direct route without catalog data links to catalogued routers of the same model
#[test]
fn a_direct_route_without_catalog_data_links_to_catalogued_routers_of_the_same_model() {
    let direct = route_entry("openai", "OpenAI", "gpt-4o", None);
    let router = route_entry("openrouter", "OpenRouter", "openai/gpt-4o", Some("openai/gpt-4o"));
    let azure = route_entry("azure", "Azure", "gpt-4o", Some("openai/gpt-4o"));
    let siblings = model_siblings(&[direct.clone(), router, azure.clone()]);
    assert_eq!(sibling_labels(&siblings, &direct), Some(strings(&["OpenRouter", "Azure"])));
    assert_eq!(sibling_labels(&siblings, &azure), Some(strings(&["OpenAI", "OpenRouter"])));
}

/// ts: two different canonical ids that share a leaf stay apart
#[test]
fn two_different_canonical_ids_that_share_a_leaf_stay_apart() {
    let first = route_entry("acme", "Acme", "large", Some("acme/large"));
    let second = route_entry("globex", "Globex", "large", Some("globex/large"));
    assert!(model_siblings(&[first.clone(), second.clone()]).is_empty());
    // An uncatalogued route with that leaf links to both; they still do not link to each other.
    let custom = route_entry("custom", "Custom", "large", None);
    let siblings = model_siblings(&[first.clone(), second, custom.clone()]);
    assert_eq!(sibling_labels(&siblings, &first), Some(strings(&["Custom"])));
    assert_eq!(sibling_labels(&siblings, &custom), Some(strings(&["Acme", "Globex"])));
}

/// ts: models from the same provider are never siblings of each other
#[test]
fn models_from_the_same_provider_are_never_siblings_of_each_other() {
    let flash = route_entry("zai", "Z.AI", "glm-5.3-flash", Some("zai/glm-5.3-flash"));
    let flashx = route_entry("zai", "Z.AI", "vendor/glm-5.3-flash", Some("zai/glm-5.3-flash"));
    let router = route_entry("openrouter", "OpenRouter", "zai/glm-5.3-flash", Some("zai/glm-5.3-flash"));
    assert!(model_siblings(&[flash.clone(), flashx.clone()]).is_empty());
    let siblings = model_siblings(&[flash.clone(), flashx.clone(), router.clone()]);
    assert_eq!(sibling_labels(&siblings, &flash), Some(strings(&["OpenRouter"])));
    assert_eq!(sibling_values(&siblings, &router), Some(vec![flash.value.clone(), flashx.value.clone()]));
    assert_eq!(also_via_label(siblings.get(&router.value).map(Vec::as_slice)).as_deref(), Some("Also via Z.AI"));
}

/// ts: three-way groups list every other route, and only the entries passed in count
#[test]
fn three_way_groups_list_every_other_route_and_only_the_entries_passed_in_count() {
    let a = route_entry("openai", "OpenAI", "gpt-4o", None);
    let b = route_entry("openrouter", "OpenRouter", "openai/gpt-4o", None);
    let c = route_entry("azure", "Azure", "GPT-4o", None);
    let all = model_siblings(&[a.clone(), b.clone(), c.clone()]);
    assert_eq!(sibling_labels(&all, &a), Some(strings(&["OpenRouter", "Azure"])));
    assert_eq!(sibling_labels(&all, &c), Some(strings(&["OpenAI", "OpenRouter"])));

    // Callers pass visible entries only, so a hidden route links nothing.
    let visible =
        visible_model_entries(&[a, b, c], Some(&json!({ "openrouter": ["openai/gpt-4o"], "azure": ["GPT-4o"] })));
    assert!(model_siblings(&visible).is_empty());
}

/// ts: the also-via label names one or two providers and counts the rest
#[test]
fn the_also_via_label_names_one_or_two_providers_and_counts_the_rest() {
    let one = vec![route_entry("openrouter", "OpenRouter", "x", None)];
    let mut two = one.clone();
    two.push(route_entry("azure", "Azure", "x", None));
    let mut four = two.clone();
    four.push(route_entry("groq", "Groq", "x", None));
    four.push(route_entry("vertex", "Vertex", "x", None));
    assert_eq!(also_via_label(None), None);
    assert_eq!(also_via_label(Some(&[])), None);
    assert_eq!(also_via_label(Some(&one)).as_deref(), Some("Also via OpenRouter"));
    assert_eq!(also_via_label(Some(&two)).as_deref(), Some("Also via OpenRouter, Azure"));
    assert_eq!(also_via_label(Some(&four)).as_deref(), Some("Also via OpenRouter, Azure +2"));
    assert_eq!(also_via_providers(Some(&four)).as_deref(), Some("OpenRouter, Azure +2"));
    assert_eq!(also_via_providers(Some(&[])), None);
}
