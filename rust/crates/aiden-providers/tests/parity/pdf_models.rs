//! port-of: main/services/pdf-extract.test.ts
//!
//! Which models read PDFs, as the bundled list and their provider say.

use std::collections::BTreeMap;

use aiden_pi_ai::types::Model;
use aiden_provider_prefs::types::ProviderModelMetadata;
use aiden_providers::bundled_catalog::shipped_catalog;
use aiden_providers::catalog::{CatalogProvider, with_working_limits};

/// ts: bundled PDF capability survives vision-only provider metadata and non-vision PDF models fall back to text
#[test]
fn a_provider_that_only_knows_about_pictures_does_not_take_pdfs_away() {
    let seen = ProviderModelMetadata { vision: Some(true), ..ProviderModelMetadata::new("provider") };
    let own = CatalogProvider {
        kind: Some("openai".into()),
        model_metadata: Some(BTreeMap::from([("gemini-2.5-pro".to_owned(), seen)])),
        ..CatalogProvider::new("google", "https://generativelanguage.googleapis.com")
    };
    let model = |input: &[&str]| Model {
        id: "gemini-2.5-pro".into(),
        api: "google-generative-ai".into(),
        context_window: 1_048_576.0,
        max_tokens: 65_536.0,
        input: input.iter().map(|kind| (*kind).to_owned()).collect(),
        ..Model::default()
    };
    let used = with_working_limits(&shipped_catalog(), &own, model(&["text", "image"]));
    assert_eq!(used.input, ["text", "image", "pdf"]);
    assert!(used.accepts_pdfs());
    assert!(!model(&["text", "pdf"]).accepts_pdfs(), "a model without pictures gets the text");
    assert!(!Model { api: "openai-completions".into(), ..used }.accepts_pdfs(), "this API has no form for a file");
}
