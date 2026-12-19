//! Port of `renderer/shared/image-generation/aspect-ratio.ts`: the aspect ratios a
//! `generate_image` call may request, and how each image provider expresses them.

use serde::{Deserialize, Serialize};

/// `ImageAspectRatio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImageAspectRatio {
    /// Square.
    #[serde(rename = "1:1")]
    Square,
    /// Wide landscape.
    #[serde(rename = "16:9")]
    Landscape16x9,
    /// Tall portrait.
    #[serde(rename = "9:16")]
    Portrait9x16,
    /// Landscape.
    #[serde(rename = "4:3")]
    Landscape4x3,
    /// Portrait.
    #[serde(rename = "3:4")]
    Portrait3x4,
    /// Photo landscape.
    #[serde(rename = "3:2")]
    Landscape3x2,
    /// Photo portrait.
    #[serde(rename = "2:3")]
    Portrait2x3,
}

/// `IMAGE_ASPECT_RATIOS`, in Aiden's order.
pub const IMAGE_ASPECT_RATIOS: [ImageAspectRatio; 7] = [
    ImageAspectRatio::Square,
    ImageAspectRatio::Landscape16x9,
    ImageAspectRatio::Portrait9x16,
    ImageAspectRatio::Landscape4x3,
    ImageAspectRatio::Portrait3x4,
    ImageAspectRatio::Landscape3x2,
    ImageAspectRatio::Portrait2x3,
];

/// The ratio the placeholder uses when a call names none (or an unknown one).
pub const DEFAULT_IMAGE_ASPECT_RATIO: ImageAspectRatio = ImageAspectRatio::Square;

impl ImageAspectRatio {
    /// The wire string, such as `16:9`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Square => "1:1",
            Self::Landscape16x9 => "16:9",
            Self::Portrait9x16 => "9:16",
            Self::Landscape4x3 => "4:3",
            Self::Portrait3x4 => "3:4",
            Self::Landscape3x2 => "3:2",
            Self::Portrait2x3 => "2:3",
        }
    }

    /// `isImageAspectRatio` as a parse.
    pub fn parse(value: &str) -> Option<Self> {
        IMAGE_ASPECT_RATIOS.into_iter().find(|ratio| ratio.as_str() == value)
    }

    /// `imageAspectRatioValue`: width over height, e.g. 16/9 for `16:9`.
    pub const fn value(self) -> f64 {
        match self {
            Self::Square => 1.0,
            Self::Landscape16x9 => 16.0 / 9.0,
            Self::Portrait9x16 => 9.0 / 16.0,
            Self::Landscape4x3 => 4.0 / 3.0,
            Self::Portrait3x4 => 3.0 / 4.0,
            Self::Landscape3x2 => 3.0 / 2.0,
            Self::Portrait2x3 => 2.0 / 3.0,
        }
    }
}

/// `FAL_IMAGE_SIZE_PRESETS`: fal's `image_size` presets. 3:2 and 2:3 have no preset.
pub const fn fal_image_size_preset(ratio: ImageAspectRatio) -> Option<&'static str> {
    match ratio {
        ImageAspectRatio::Square => Some("square_hd"),
        ImageAspectRatio::Landscape16x9 => Some("landscape_16_9"),
        ImageAspectRatio::Portrait9x16 => Some("portrait_16_9"),
        ImageAspectRatio::Landscape4x3 => Some("landscape_4_3"),
        ImageAspectRatio::Portrait3x4 => Some("portrait_4_3"),
        ImageAspectRatio::Landscape3x2 | ImageAspectRatio::Portrait2x3 => None,
    }
}

/// `FAL_CUSTOM_IMAGE_SIZES`: `(width, height)` for ratios fal has no preset for.
pub const fn fal_custom_image_size(ratio: ImageAspectRatio) -> Option<(u32, u32)> {
    match ratio {
        ImageAspectRatio::Landscape3x2 => Some((1536, 1024)),
        ImageAspectRatio::Portrait2x3 => Some((1024, 1536)),
        _ => None,
    }
}

/// `FalAspectRatioSupport`: an `aspect_ratio` string from a known set, or an `image_size` preset.
/// `custom_sizes` marks a model whose `image_size` also takes `{ width, height }`; it is set only
/// where fal documents that, never as a guess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "field")]
pub enum FalAspectRatioSupport {
    /// `aspect_ratio`.
    #[serde(rename = "aspect_ratio")]
    AspectRatio {
        /// Ratios the model accepts.
        values: Vec<ImageAspectRatio>,
    },
    /// `image_size`.
    #[serde(rename = "image_size")]
    ImageSize {
        /// The model also takes a `{ width, height }` object.
        #[serde(default, rename = "customSizes", skip_serializing_if = "Option::is_none")]
        custom_sizes: Option<bool>,
    },
}

/// The request field and value that ask a fal model for a ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FalAspectRatioInput {
    /// `aspect_ratio: "16:9"`.
    AspectRatio(ImageAspectRatio),
    /// `image_size: "square_hd"`.
    ImageSizePreset(&'static str),
    /// `image_size: { width, height }`.
    ImageSizeCustom {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
}

/// `falAspectRatioInput`: `None` when the model can't express the ratio (the field is omitted).
pub fn fal_aspect_ratio_input(
    support: Option<&FalAspectRatioSupport>,
    ratio: Option<ImageAspectRatio>,
) -> Option<FalAspectRatioInput> {
    let (support, ratio) = (support?, ratio?);
    match support {
        FalAspectRatioSupport::AspectRatio { values } => {
            values.contains(&ratio).then_some(FalAspectRatioInput::AspectRatio(ratio))
        }
        FalAspectRatioSupport::ImageSize { custom_sizes } => {
            if let Some(preset) = fal_image_size_preset(ratio) {
                return Some(FalAspectRatioInput::ImageSizePreset(preset));
            }
            if *custom_sizes != Some(true) {
                return None;
            }
            fal_custom_image_size(ratio).map(|(width, height)| FalAspectRatioInput::ImageSizeCustom { width, height })
        }
    }
}

/// `supportedImageAspectRatios`: the ratios in a provider's enum that Aiden can request, in
/// Aiden's order.
pub fn supported_image_aspect_ratios(values: &[aiden_json::Value]) -> Vec<ImageAspectRatio> {
    IMAGE_ASPECT_RATIOS
        .into_iter()
        .filter(|ratio| values.iter().any(|value| value.as_str() == Some(ratio.as_str())))
        .collect()
}
