//! port-of: renderer/shared/image-generation/catalog.test.ts

use std::collections::HashSet;

use aiden_image_generation::catalog::{curated_image_models, infer_image_model_maker};
use aiden_image_generation::types::{ImageGenerationProviderId, ImageModelAdapter, REPLICATE_REFERENCE_FIELDS};
use pretty_assertions::assert_eq;

/// ts: maker inference reads model families before owners
#[test]
fn maker_inference_reads_model_families_before_owners() {
    let cases = [
        ("fal", "fal-ai/flux/schnell", Some("black-forest-labs")),
        ("fal", "fal-ai/flux-pro/kontext/max", Some("black-forest-labs")),
        ("openrouter", "black-forest-labs/flux.2-pro", Some("black-forest-labs")),
        ("openrouter", "bytedance-seed/seedream-4.5", Some("bytedance")),
        ("fal", "fal-ai/nano-banana-pro", Some("google")),
        ("replicate", "google/imagen-4-ultra", Some("google")),
        ("openrouter", "google/gemini-3-pro-image", Some("google")),
        ("openrouter", "openai/gpt-image-2", Some("openai")),
        ("openrouter", "openai/gpt-5-image-mini", Some("openai")),
        ("openrouter", "x-ai/grok-imagine-image-2.0", Some("xai")),
        ("fal", "alibaba/qwen-image-3/text-to-image", Some("qwen")),
        ("fal", "fal-ai/hunyuan-image/v3/instruct/text-to-image", Some("tencent-hunyuan")),
        ("fal", "fal-ai/kling-image/v3/text-to-image", Some("kling")),
        ("replicate", "ideogram-ai/ideogram-v4-turbo", Some("ideogram")),
        ("replicate", "recraft-ai/recraft-v4.1-pro", Some("recraft")),
        ("fal", "krea/v2/large/text-to-image", Some("krea")),
        ("fal", "fal-ai/stable-diffusion-v35-large", Some("stability-ai")),
        ("fal", "bria/fibo-gen-1.5/text-to-image", Some("bria")),
        ("replicate", "luma/photon", Some("luma")),
        ("fal", "microsoft/mai-image-2.5-pro", Some("microsoft")),
        ("fal", "meta/muse-image/text-to-image", Some("meta")),
        ("replicate", "nvidia/sana", Some("nvidia")),
        ("replicate", "prunaai/hidream-l1-fast", Some("pruna-ai")),
        ("openrouter", "openrouter/auto", Some("openrouter")),
        ("replicate", "openrouter/auto", None),
        ("openrouter", "sourceful/riverflow-v2-pro", None),
        ("fal", "fal-ai/some-unknown-model", None),
        ("fal", "", None),
    ];
    for (provider, id, maker) in cases {
        assert_eq!(infer_image_model_maker(provider, id), maker, "{provider} {id}");
    }
}

/// ts: curated entries are unique and their reference metadata is self-consistent
#[test]
fn curated_entries_are_unique_and_self_consistent() {
    for provider in [ImageGenerationProviderId::Replicate, ImageGenerationProviderId::Fal] {
        let list = curated_image_models(provider);
        assert!(!list.is_empty());
        let ids: HashSet<&str> = list.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids.len(), list.len());
        for entry in list {
            assert_eq!(entry.provider, provider, "{}", entry.id);
            match &entry.adapter {
                ImageModelAdapter::Replicate(adapter) => {
                    assert_eq!(entry.accepts_reference_images, adapter.reference_field.is_some(), "{}", entry.id);
                    assert!(adapter.reference_field.is_none_or(|field| REPLICATE_REFERENCE_FIELDS.contains(&field)));
                }
                ImageModelAdapter::Fal(adapter) => {
                    assert_eq!(adapter.text_endpoint, entry.id);
                    assert_eq!(entry.accepts_reference_images, adapter.edit_endpoint.is_some(), "{}", entry.id);
                }
                ImageModelAdapter::Openrouter(_) => panic!("{} has a foreign adapter", entry.id),
            }
        }
    }
}
