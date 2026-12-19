//! port-of: main/services/image-generation/settings-store.test.ts

use std::collections::BTreeMap;

use aiden_image_generation::catalog::curated_image_models;
use aiden_image_generation::settings_store::{
    FetchedImageCatalog, FileImageGenerationSettingsStore, IMAGE_GENERATION_SETTINGS_FILE, ImageGenerationSettings,
    ImageGenerationSettingsStore as _, normalize_image_generation_settings, parse_image_catalog_entry,
};
use aiden_image_generation::types::{
    ImageGenerationProviderId, ImageModelAdapter, ImageModelRef, ReplicateAdapter, ReplicateReferenceField,
    ReplicateReferenceMode,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

const FAL: ImageGenerationProviderId = ImageGenerationProviderId::Fal;
const REPLICATE: ImageGenerationProviderId = ImageGenerationProviderId::Replicate;
const SCHNELL: &str = "fal-ai/flux/schnell";

fn fetched_entry(id: &str, kind: &str) -> Value {
    json!({
        "provider": "fal",
        "id": id,
        "name": "FLUX Schnell",
        "maker": "black-forest-labs",
        "acceptsReferenceImages": false,
        "adapter": { "kind": kind, "textEndpoint": id },
    })
}

/// ts: a missing file reads as defaults and a saved document round-trips with mode 0600
#[test]
fn a_saved_document_round_trips_with_mode_0600() {
    let root = tempfile::tempdir().unwrap();
    let store = FileImageGenerationSettingsStore::new(root.path());
    assert_eq!(store.read().unwrap(), ImageGenerationSettings::default());

    let default_model = Some(ImageModelRef { provider: FAL, id: SCHNELL.to_owned() });
    let chosen = default_model.clone();
    let update = store.update(Box::new(move |draft| {
        draft.default_model = chosen;
        draft.enabled.insert(FAL, BTreeMap::from([(SCHNELL.to_owned(), false)]));
        let models = vec![parse_image_catalog_entry(FAL, &fetched_entry(SCHNELL, "fal")).unwrap()];
        draft.fetched.insert(FAL, FetchedImageCatalog { fetched_at: 1_760_000_000_000, models });
        Ok(())
    }));
    update.unwrap();

    let settings = FileImageGenerationSettingsStore::new(root.path()).read().unwrap();
    assert_eq!(settings.default_model, default_model);
    assert_eq!(settings.enabled[&FAL][SCHNELL], false);
    assert_eq!(settings.fetched[&FAL].models[0].id, SCHNELL);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let metadata = std::fs::metadata(root.path().join(IMAGE_GENERATION_SETTINGS_FILE)).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
}

/// ts: a mutation that would write an invalid document is refused and nothing changes
#[test]
fn a_mutation_that_would_write_an_invalid_document_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let store = FileImageGenerationSettingsStore::new(root.path());
    let refused = store.update(Box::new(|draft| {
        draft.default_model = Some(ImageModelRef { provider: REPLICATE, id: "not a model id".to_owned() });
        Ok(())
    }));
    assert!(refused.unwrap_err().to_string().contains("invalid"));
    assert_eq!(store.read().unwrap().default_model, None);
}

/// ts: a corrupt or tampered file resets to defaults and is reported
#[test]
fn a_corrupt_or_tampered_file_resets_to_defaults() {
    let mut tampered = json!({ "version": 1, "fetched": { "fal": { "fetchedAt": 1 } } });
    let fetched = tampered.as_object_mut().unwrap().get_mut("fetched").unwrap().as_object_mut().unwrap();
    let cache = fetched.get_mut("fal").unwrap().as_object_mut().unwrap();
    cache.insert("models", Value::Array(vec![fetched_entry(SCHNELL, "replicate")]));
    for contents in [
        "{not json".to_owned(),
        r#"{"version":2}"#.to_owned(),
        r#"{"version":1,"custom":{"anthropic":[]}}"#.to_owned(),
        aiden_json::to_string(&tampered),
    ] {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(IMAGE_GENERATION_SETTINGS_FILE), &contents).unwrap();
        let store = FileImageGenerationSettingsStore::new(root.path());
        assert_eq!(store.read().unwrap(), ImageGenerationSettings::default(), "{contents}");
        assert!(store.loaded_from_corrupt_file().unwrap(), "{contents}");
    }
}

fn custom(provider: &str, entries: Vec<Value>) -> Value {
    let mut list = aiden_json::Object::new();
    list.insert(provider, Value::Array(entries));
    let mut document = json!({ "version": 1 });
    document.as_object_mut().unwrap().insert("custom", Value::Object(list));
    document
}

fn replicate_entry(adapter: Value) -> Value {
    let mut entry = json!({ "provider": "replicate", "id": "a/b", "name": "A", "acceptsReferenceImages": true });
    entry.as_object_mut().unwrap().insert("adapter", adapter);
    custom("replicate", vec![entry])
}

/// ts: validation enforces per-provider id shapes, adapter fields and size bounds
#[test]
fn validation_enforces_id_shapes_adapter_fields_and_bounds() {
    let valid = |document: &Value| normalize_image_generation_settings(document);
    assert!(valid(&json!({ "version": 1, "enabled": { "replicate": { "owner/name/extra": true } } })).is_err());
    assert!(valid(&json!({ "version": 1, "enabled": { "openrouter": { "vendor/model": "yes" } } })).is_err());
    assert!(valid(&replicate_entry(json!({ "kind": "replicate", "referenceField": "mask" }))).is_err());
    let entries = |count| (0..count).map(|index| fetched_entry(&format!("a/m{index}"), "fal")).collect();
    assert!(valid(&custom("fal", entries(51))).is_err());
    assert!(valid(&custom("fal", entries(50))).is_ok());

    // A reference mode is only "array" or "single", and only alongside a reference field.
    let many = json!({ "kind": "replicate", "referenceField": "image", "referenceMode": "many" });
    assert!(valid(&replicate_entry(many)).is_err());
    assert!(valid(&replicate_entry(json!({ "kind": "replicate", "referenceMode": "array" }))).is_err());
    let array = json!({ "kind": "replicate", "referenceField": "image", "referenceMode": "array" });
    let array = valid(&replicate_entry(array)).unwrap();
    assert_eq!(
        array.custom[&REPLICATE][0].adapter,
        ImageModelAdapter::Replicate(ReplicateAdapter {
            reference_field: Some(ReplicateReferenceField::Image),
            reference_mode: Some(ReplicateReferenceMode::Array),
            ..ReplicateAdapter::default()
        })
    );
    // Reference support is derived from the adapter, never trusted from the file.
    let derived = valid(&replicate_entry(json!({ "kind": "replicate" }))).unwrap();
    assert!(!derived.custom[&REPLICATE][0].accepts_reference_images);
}

/// ts: every bundled curated entry passes the stored-entry validator unchanged
#[test]
fn every_curated_entry_passes_the_stored_entry_validator() {
    for entry in [REPLICATE, FAL].into_iter().flat_map(curated_image_models) {
        let stored = aiden_json::to_value(entry).unwrap();
        assert_eq!(parse_image_catalog_entry(entry.provider, &stored).as_ref(), Ok(entry), "{}", entry.id);
    }
}
