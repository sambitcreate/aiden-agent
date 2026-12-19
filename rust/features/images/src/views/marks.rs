//! The marks beside image models (`image-model-logo.tsx`).

use aiden_create_images::port::ImageModelOption;
use aiden_icons::{Logo, image_model_logo, provider_logo};
use aiden_image_generation::catalog::infer_image_model_maker;
use aiden_ui::Pal;
use rune::{El, el, icon, text};

/// Makers whose chat-provider mark is reused.
const SHARED: [&str; 7] = ["deepseek", "google", "minimax", "nvidia", "openai", "openrouter", "xai"];

/// What stands beside an image model or provider.
#[derive(Debug, Clone)]
pub enum ImageMark {
    /// A bundled mark.
    Logo(&'static Logo),
    /// The name's initial, where no mark exists (`MarkInitial`).
    Initial(String),
}

impl ImageMark {
    fn of(logo: Option<&'static Logo>, label: &str) -> Self {
        logo.map_or_else(
            || {
                Self::Initial(
                    label.trim().chars().next().map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect()),
                )
            },
            Self::Logo,
        )
    }
}

fn logo(slug: &str) -> Option<&'static Logo> {
    image_model_logo(slug).or_else(|| provider_logo(slug).filter(|_| SHARED.contains(&slug)))
}

/// The maker's mark for an image model; a stated maker wins over a guess from its id.
pub fn option_logo(option: &ImageModelOption) -> Option<&'static Logo> {
    let inferred = || infer_image_model_maker(&option.provider, &option.model);
    logo(option.maker.as_deref().or_else(inferred)?)
}

/// `ImageModelLogo`: the maker's mark, or the model name's initial.
pub fn option_mark(option: &ImageModelOption) -> ImageMark {
    ImageMark::of(option_logo(option), &option.label)
}

/// `ImageProviderLogo`: the mark of an image provider (OpenRouter, Replicate, fal).
pub fn image_provider_mark(id: &str, label: &str) -> ImageMark {
    ImageMark::of(logo(id), label)
}

/// A mark painted in the secondary text color. The name beside it says the same, so it is
/// hidden from assistive tech.
pub fn mark_view(mark: &ImageMark, key: &str, size: f32, p: &Pal) -> El {
    match mark {
        ImageMark::Logo(logo) => {
            icon(&logo.icon, size).key(format!("{key}-{}", logo.slug)).color(p.text2).a11y_hidden()
        }
        ImageMark::Initial(initial) => el()
            .key(format!("{key}-initial"))
            .size(size, size)
            .radius(size * 0.28)
            .fill(p.control)
            .items_center()
            .justify_center()
            .child(text(initial.clone()).font(rune::TextStyle::new(size * 0.62, 600.0)).color(p.text2))
            .a11y_hidden(),
    }
}
