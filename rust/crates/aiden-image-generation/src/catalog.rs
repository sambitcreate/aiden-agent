//! Port of `renderer/shared/image-generation/catalog.ts`: curated, bundled image-model catalogs
//! for Replicate and fal, plus maker inference for logos. OpenRouter's curated list comes from
//! Pi's bundled catalog.
//!
//! Reference-image fields are listed only where they were verified; a model whose field is
//! unknown is offered as text-to-image only. Aspect-ratio support follows the same rule.

use std::sync::LazyLock;

use regex::Regex;

use crate::aspect_ratio::{FalAspectRatioSupport, IMAGE_ASPECT_RATIOS, ImageAspectRatio};
use crate::types::{
    FalAdapter, FalReferenceField, ImageCatalogEntry, ImageGenerationProviderId, ImageModelAdapter, ReplicateAdapter,
    ReplicateReferenceField, ReplicateReferenceMode,
};

type ReplicateReference = (ReplicateReferenceField, u32, Option<ReplicateReferenceMode>);

fn replicate(
    id: &str,
    name: &str,
    maker: &str,
    reference: Option<ReplicateReference>,
    aspect_ratios: Option<&[ImageAspectRatio]>,
) -> ImageCatalogEntry {
    ImageCatalogEntry {
        provider: ImageGenerationProviderId::Replicate,
        id: id.to_owned(),
        name: name.to_owned(),
        maker: Some(maker.to_owned()),
        accepts_reference_images: reference.is_some(),
        adapter: ImageModelAdapter::Replicate(ReplicateAdapter {
            reference_field: reference.map(|(field, _, _)| field),
            reference_mode: reference.and_then(|(_, _, mode)| mode),
            max_references: reference.map(|(_, max, _)| max),
            aspect_ratios: aspect_ratios.map(<[ImageAspectRatio]>::to_vec),
            ..ReplicateAdapter::default()
        }),
    }
}

/// How a curated fal model takes a shape.
#[derive(Clone, Copy)]
enum FalShape {
    Unknown,
    Aspect,
    Size,
    /// fal's FLUX endpoints also take a custom `{ width, height }` image_size.
    FluxSize,
}

fn fal(
    id: &str,
    name: &str,
    maker: &str,
    edit: Option<(&str, FalReferenceField)>,
    shape: FalShape,
) -> ImageCatalogEntry {
    ImageCatalogEntry {
        provider: ImageGenerationProviderId::Fal,
        id: id.to_owned(),
        name: name.to_owned(),
        maker: Some(maker.to_owned()),
        accepts_reference_images: edit.is_some(),
        adapter: ImageModelAdapter::Fal(FalAdapter {
            text_endpoint: id.to_owned(),
            edit_endpoint: edit.map(|(endpoint, _)| endpoint.to_owned()),
            reference_field: edit.map(|(_, field)| field),
            max_references: edit.map(|(_, field)| if field == FalReferenceField::ImageUrl { 1 } else { 4 }),
            aspect_ratio: match shape {
                FalShape::Unknown => None,
                FalShape::Aspect => Some(FalAspectRatioSupport::AspectRatio { values: ALL.to_vec() }),
                FalShape::Size => Some(FalAspectRatioSupport::ImageSize { custom_sizes: None }),
                FalShape::FluxSize => Some(FalAspectRatioSupport::ImageSize { custom_sizes: Some(true) }),
            },
        }),
    }
}

const BFL: &str = "black-forest-labs";

/// Every ratio Aiden can request (FLUX, Nano Banana, Seedream, Ideogram, Recraft accept all seven).
const ALL: [ImageAspectRatio; 7] = IMAGE_ASPECT_RATIOS;
/// Imagen 4 takes no 3:2 or 2:3.
const IMAGEN: [ImageAspectRatio; 5] = [
    ImageAspectRatio::Square,
    ImageAspectRatio::Landscape16x9,
    ImageAspectRatio::Portrait9x16,
    ImageAspectRatio::Landscape4x3,
    ImageAspectRatio::Portrait3x4,
];
/// GPT Image takes square, landscape 3:2 and portrait 2:3 only.
const GPT_IMAGE: [ImageAspectRatio; 3] =
    [ImageAspectRatio::Square, ImageAspectRatio::Landscape3x2, ImageAspectRatio::Portrait2x3];

static CURATED_REPLICATE: LazyLock<Vec<ImageCatalogEntry>> = LazyLock::new(|| {
    vec![
        replicate(
            "black-forest-labs/flux-3-image",
            "FLUX.3",
            BFL,
            Some((ReplicateReferenceField::Images, 10, None)),
            None,
        ),
        replicate(
            "black-forest-labs/flux-2-max",
            "FLUX.2 Max",
            BFL,
            Some((ReplicateReferenceField::InputImages, 8, None)),
            Some(&ALL),
        ),
        replicate(
            "black-forest-labs/flux-2-pro",
            "FLUX.2 Pro",
            BFL,
            Some((ReplicateReferenceField::InputImages, 8, None)),
            Some(&ALL),
        ),
        replicate("black-forest-labs/flux-2-flex", "FLUX.2 Flex", BFL, None, Some(&ALL)),
        replicate(
            "black-forest-labs/flux-kontext-max",
            "FLUX Kontext Max",
            BFL,
            Some((ReplicateReferenceField::InputImage, 4, None)),
            Some(&ALL),
        ),
        replicate("black-forest-labs/flux-1.1-pro-ultra", "FLUX 1.1 Pro Ultra", BFL, None, Some(&ALL)),
        replicate("black-forest-labs/flux-schnell", "FLUX Schnell", BFL, None, Some(&ALL)),
        replicate(
            "google/nano-banana-2.1",
            "Nano Banana 2.1",
            "google",
            Some((ReplicateReferenceField::ImageInput, 14, None)),
            Some(&ALL),
        ),
        replicate(
            "google/nano-banana-pro",
            "Nano Banana Pro",
            "google",
            Some((ReplicateReferenceField::ImageInput, 14, None)),
            Some(&ALL),
        ),
        replicate("google/imagen-4-ultra", "Imagen 4 Ultra", "google", None, Some(&IMAGEN)),
        replicate("google/imagen-4-fast", "Imagen 4 Fast", "google", None, Some(&IMAGEN)),
        replicate(
            "openai/gpt-image-2",
            "GPT Image 2",
            "openai",
            Some((ReplicateReferenceField::InputImages, 4, None)),
            Some(&GPT_IMAGE),
        ),
        replicate(
            "openai/gpt-image-2.5-flare",
            "GPT Image 2.5 Flare",
            "openai",
            Some((ReplicateReferenceField::InputImages, 4, None)),
            Some(&GPT_IMAGE),
        ),
        replicate(
            "bytedance/seedream-5-pro",
            "Seedream 5 Pro",
            "bytedance",
            Some((ReplicateReferenceField::ImageInput, 10, None)),
            Some(&ALL),
        ),
        replicate(
            "bytedance/seedream-4.5",
            "Seedream 4.5",
            "bytedance",
            Some((ReplicateReferenceField::ImageInput, 10, None)),
            Some(&ALL),
        ),
        replicate(
            "xai/grok-imagine-image-2",
            "Grok Imagine 2",
            "xai",
            Some((ReplicateReferenceField::Image, 4, None)),
            None,
        ),
        replicate("ideogram-ai/ideogram-4-5", "Ideogram 4.5", "ideogram", None, Some(&ALL)),
        replicate("ideogram-ai/ideogram-v4-turbo", "Ideogram 4 Turbo", "ideogram", None, Some(&ALL)),
        replicate("recraft-ai/recraft-v4.1-pro", "Recraft 4.1 Pro", "recraft", None, Some(&ALL)),
        replicate("qwen/qwen-image-2-pro", "Qwen Image 2 Pro", "qwen", None, None),
        replicate(
            "qwen/qwen-image-edit-2511",
            "Qwen Image Edit 2511",
            "qwen",
            Some((ReplicateReferenceField::Image, 3, Some(ReplicateReferenceMode::Array))),
            None,
        ),
        replicate("tencent/hunyuan-image-3", "Hunyuan Image 3", "tencent-hunyuan", None, None),
        replicate("luma/photon", "Luma Photon", "luma", None, None),
        replicate(
            "minimax/image-01",
            "MiniMax Image 01",
            "minimax",
            Some((ReplicateReferenceField::SubjectReference, 4, None)),
            None,
        ),
        replicate("bria/fibo", "Bria FIBO", "bria", None, None),
        replicate("stability-ai/stable-diffusion-3.5-large", "Stable Diffusion 3.5 Large", "stability-ai", None, None),
        replicate("nvidia/sana", "NVIDIA Sana", "nvidia", None, None),
    ]
});

static CURATED_FAL: LazyLock<Vec<ImageCatalogEntry>> = LazyLock::new(|| {
    vec![
        fal(
            "blackforestlabs/flux-3/text-to-image",
            "FLUX.3",
            BFL,
            Some(("blackforestlabs/flux-3/edit-image", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal("fal-ai/flux-2-max", "FLUX.2 Max", BFL, None, FalShape::FluxSize),
        fal("fal-ai/flux-2-pro", "FLUX.2 Pro", BFL, None, FalShape::FluxSize),
        fal("fal-ai/flux-2/klein/9b", "FLUX.2 Klein 9B", BFL, None, FalShape::FluxSize),
        fal(
            "fal-ai/flux-pro/kontext/max/text-to-image",
            "FLUX Kontext Max",
            BFL,
            Some(("fal-ai/flux-pro/kontext/max", FalReferenceField::ImageUrl)),
            FalShape::Aspect,
        ),
        fal("fal-ai/flux/schnell", "FLUX Schnell", BFL, None, FalShape::FluxSize),
        fal(
            "google/nano-banana-2.1",
            "Nano Banana 2.1",
            "google",
            Some(("google/nano-banana-2.1/edit", FalReferenceField::ImageUrls)),
            FalShape::Aspect,
        ),
        fal(
            "fal-ai/nano-banana-pro",
            "Nano Banana Pro",
            "google",
            Some(("fal-ai/nano-banana-pro/edit", FalReferenceField::ImageUrls)),
            FalShape::Aspect,
        ),
        fal(
            "openai/gpt-image-2",
            "GPT Image 2",
            "openai",
            Some(("openai/gpt-image-2/edit", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal(
            "openai/gpt-image-2.5/flare/text-to-image",
            "GPT Image 2.5 Flare",
            "openai",
            Some(("openai/gpt-image-2.5/flare/edit", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal(
            "bytedance/seedream/v5/pro/text-to-image",
            "Seedream 5 Pro",
            "bytedance",
            Some(("bytedance/seedream/v5/pro/edit", FalReferenceField::ImageUrls)),
            FalShape::Size,
        ),
        fal("bytedance/seedream/v5/flash/text-to-image", "Seedream 5 Flash", "bytedance", None, FalShape::Size),
        fal(
            "xai/grok-imagine-image/v2.0/text-to-image",
            "Grok Imagine 2",
            "xai",
            Some(("xai/grok-imagine-image/v2.0/edit", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal(
            "ideogram/v4.5",
            "Ideogram 4.5",
            "ideogram",
            Some(("ideogram/v4.5/edit", FalReferenceField::ImageUrls)),
            FalShape::Size,
        ),
        fal("fal-ai/recraft/v4.1/pro/text-to-image", "Recraft 4.1 Pro", "recraft", None, FalShape::Size),
        fal(
            "alibaba/qwen-image-3/text-to-image",
            "Qwen Image 3",
            "qwen",
            Some(("alibaba/qwen-image-3/edit", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal(
            "microsoft/mai-image-2.5-pro",
            "MAI Image 2.5 Pro",
            "microsoft",
            Some(("microsoft/mai-image-2.5-pro/edit", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal(
            "meta/muse-image/text-to-image",
            "Muse Image",
            "meta",
            Some(("meta/muse-image/edit", FalReferenceField::ImageUrls)),
            FalShape::Unknown,
        ),
        fal("krea/v2/large/text-to-image", "Krea 2 Large", "krea", None, FalShape::Unknown),
        fal(
            "fal-ai/hunyuan-image/v3/instruct/text-to-image",
            "Hunyuan Image 3",
            "tencent-hunyuan",
            None,
            FalShape::Unknown,
        ),
        fal("fal-ai/kling-image/v3/text-to-image", "Kling Image 3", "kling", None, FalShape::Unknown),
        fal("bria/fibo-gen-1.5/text-to-image", "Bria FIBO", "bria", None, FalShape::Unknown),
        fal("fal-ai/stable-diffusion-v35-large", "Stable Diffusion 3.5 Large", "stability-ai", None, FalShape::Unknown),
        fal("fal-ai/minimax/image-01", "MiniMax Image 01", "minimax", None, FalShape::Unknown),
    ]
});

/// `curatedImageModels` (`CURATED_REPLICATE_IMAGE_MODELS`, `CURATED_FAL_IMAGE_MODELS`).
pub fn curated_image_models(provider: ImageGenerationProviderId) -> &'static [ImageCatalogEntry] {
    match provider {
        ImageGenerationProviderId::Replicate => &CURATED_REPLICATE,
        ImageGenerationProviderId::Fal => &CURATED_FAL,
        ImageGenerationProviderId::Openrouter => &[],
    }
}

/// Model-family keywords win over the owner or namespace (e.g. `fal-ai/flux`).
const MAKER_KEYWORDS: &[(&str, &str)] = &[
    (r"(?:^|[^a-z])flux(?:[^a-z]|$)|kontext", "black-forest-labs"),
    (r"seedream|seededit", "bytedance"),
    (r"nano-banana|imagen|gemini", "google"),
    (r"gpt-image|dall-e|gpt-5(?:\.\d+)?-image", "openai"),
    (r"grok", "xai"),
    (r"qwen", "qwen"),
    (r"hunyuan", "tencent-hunyuan"),
    (r"kling", "kling"),
    (r"ideogram", "ideogram"),
    (r"recraft", "recraft"),
    (r"krea", "krea"),
    (r"minimax", "minimax"),
    (r"stable-diffusion|sdxl|(?:^|[^a-z])sd-?3", "stability-ai"),
    (r"(?:^|[^a-z])fibo|(?:^|/)bria", "bria"),
    (r"photon|(?:^|/)luma", "luma"),
    (r"mai-image", "microsoft"),
    (r"muse-image", "meta"),
    (r"midjourney", "midjourney"),
    (r"(?:^|/)reve", "reve"),
    (r"(?:^|[^a-z])ltx", "lightricks"),
    (r"runway|(?:^|/)gen-?4", "runway"),
    (r"(?:^|/)sana", "nvidia"),
];

static MAKER_PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    MAKER_KEYWORDS.iter().filter_map(|(pattern, maker)| Some((Regex::new(pattern).ok()?, *maker))).collect()
});

/// `MAKER_OWNERS`: owner or namespace segment (first path segment) to logo slug.
fn maker_for_owner(owner: &str) -> Option<&'static str> {
    Some(match owner {
        "black-forest-labs" => "black-forest-labs",
        "blackforestlabs" => "black-forest-labs",
        "bfl" => "black-forest-labs",
        "google" => "google",
        "openai" => "openai",
        "bytedance" => "bytedance",
        "bytedance-seed" => "bytedance",
        "xai" => "xai",
        "x-ai" => "xai",
        "ideogram" => "ideogram",
        "ideogram-ai" => "ideogram",
        "recraft" => "recraft",
        "recraft-ai" => "recraft",
        "qwen" => "qwen",
        "alibaba" => "alibaba",
        "tencent" => "tencent-hunyuan",
        "luma" => "luma",
        "minimax" => "minimax",
        "bria" => "bria",
        "stability-ai" => "stability-ai",
        "nvidia" => "nvidia",
        "krea" => "krea",
        "microsoft" => "microsoft",
        "meta" => "meta",
        "kwaivgi" => "kling",
        "prunaai" => "pruna-ai",
        "pruna-ai" => "pruna-ai",
        "runwayml" => "runway",
        "lightricks" => "lightricks",
        "deepseek" => "deepseek",
        _ => return None,
    })
}

/// `inferImageModelMaker`: the maker logo slug for an image model id. Pure and offline: the
/// name's model family wins, then the owner or namespace. Unknown makers return `None` so the
/// UI can fall back to an initial.
pub fn infer_image_model_maker(provider_id: &str, model_id: &str) -> Option<&'static str> {
    let id = model_id.trim().to_lowercase();
    if id.is_empty() {
        return None;
    }
    if let Some((_, maker)) = MAKER_PATTERNS.iter().find(|(pattern, _)| pattern.is_match(&id)) {
        return Some(maker);
    }
    let owner = id.split('/').next().unwrap_or_default();
    if let Some(maker) = maker_for_owner(owner) {
        return Some(maker);
    }
    // OpenRouter's own routers carry the OpenRouter mark.
    (provider_id == "openrouter" && owner == "openrouter").then_some("openrouter")
}

/// `openRouterImageModelDisplayName`: drops the "Vendor: " prefix, since the maker logo says it.
pub fn open_router_image_model_display_name(name: &str) -> String {
    let stripped = name.split_once(':').and_then(|(vendor, rest)| {
        let units = vendor.encode_utf16().count();
        let trimmed = rest.trim_start();
        ((1..=40).contains(&units) && trimmed.len() < rest.len()).then_some(trimmed)
    });
    let display = stripped.unwrap_or(name).trim();
    if display.is_empty() { name.to_owned() } else { display.to_owned() }
}
