//! A Bot's model and photo model choice (`renderer/main/bots/bot-model-choice.ts`).

use crate::bot_access_draft::{
    BotAccessUpdate, BotCapabilityCatalog, BotModelOption, BotProviderOption, VisionModelUpdate, first_available_model,
    first_available_vision_model,
};

/// A Bot's model and, when that model reads text only, the model its photos and screenshots go
/// to. Ids are the catalog's opaque ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotModelChoice {
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub vision_provider_id: Option<String>,
    pub vision_model_id: Option<String>,
}

impl BotModelChoice {
    pub fn with_primary(provider_id: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self { provider_id: Some(provider_id.into()), model_id: Some(model_id.into()), ..Self::default() }
    }
}

/// A catalog entry found by opaque provider and model id.
#[derive(Clone, Copy, Debug)]
pub struct FoundBotModel<'a> {
    pub provider: &'a BotProviderOption,
    pub model: &'a BotModelOption,
}

/// `findBotModel`.
pub fn find_bot_model<'a>(
    catalog: &'a BotCapabilityCatalog,
    provider_id: Option<&str>,
    model_id: Option<&str>,
) -> Option<FoundBotModel<'a>> {
    let (Some(provider_id), Some(model_id)) =
        (provider_id.filter(|s| !s.is_empty()), model_id.filter(|s| !s.is_empty()))
    else {
        return None;
    };
    let provider = catalog.providers.iter().find(|provider| provider.id == provider_id)?;
    let model = provider.models.iter().find(|model| model.id == model_id)?;
    Some(FoundBotModel { provider, model })
}

/// `botModelUsable`.
pub fn bot_model_usable(found: Option<FoundBotModel<'_>>) -> bool {
    found.is_some_and(|found| found.provider.available && found.model.available)
}

/// Today's default for a new Bot: the first model, plus a photo model when it reads text only.
pub fn recommended_bot_model_choice(catalog: &BotCapabilityCatalog) -> BotModelChoice {
    let Some(model) = first_available_model(catalog) else {
        return BotModelChoice::default();
    };
    let reads_images = find_bot_model(catalog, Some(&model.provider_id), Some(&model.model_id))
        .is_some_and(|found| found.model.supports_images == Some(true));
    let vision = if reads_images { None } else { first_available_vision_model(catalog, Some(&model.provider_id)) };
    BotModelChoice {
        provider_id: Some(model.provider_id),
        model_id: Some(model.model_id),
        vision_provider_id: vision.as_ref().map(|vision| vision.provider_id.clone()),
        vision_model_id: vision.as_ref().map(|vision| vision.model_id.clone()),
    }
}

/// Picks the primary model. A model that reads images needs no photo model; a text-only one keeps
/// a still-usable photo model, else gets the first available. An unusable choice returns `current`
/// unchanged.
pub fn choose_bot_model(
    catalog: &BotCapabilityCatalog,
    current: &BotModelChoice,
    provider_id: &str,
    model_id: &str,
) -> BotModelChoice {
    let found = find_bot_model(catalog, Some(provider_id), Some(model_id));
    if !bot_model_usable(found) {
        return current.clone();
    }
    let Some(found) = found else {
        return current.clone();
    };
    if found.model.supports_images == Some(true) {
        return BotModelChoice {
            provider_id: Some(provider_id.to_owned()),
            model_id: Some(model_id.to_owned()),
            vision_provider_id: None,
            vision_model_id: None,
        };
    }
    let kept = find_bot_model(catalog, current.vision_provider_id.as_deref(), current.vision_model_id.as_deref());
    let vision = if let Some(kept) = kept
        && bot_model_usable(Some(kept))
        && kept.model.supports_images == Some(true)
    {
        Some((kept.provider.id.clone(), kept.model.id.clone()))
    } else {
        first_available_vision_model(catalog, Some(provider_id))
            .map(|selection| (selection.provider_id, selection.model_id))
    };
    BotModelChoice {
        provider_id: Some(provider_id.to_owned()),
        model_id: Some(model_id.to_owned()),
        vision_provider_id: vision.as_ref().map(|(provider, _)| provider.clone()),
        vision_model_id: vision.as_ref().map(|(_, model)| model.clone()),
    }
}

/// Picks the photo model; only a usable model that reads images is accepted.
pub fn choose_bot_vision_model(
    catalog: &BotCapabilityCatalog,
    current: &BotModelChoice,
    provider_id: &str,
    model_id: &str,
) -> BotModelChoice {
    let found = find_bot_model(catalog, Some(provider_id), Some(model_id));
    if !bot_model_usable(found) || found.is_none_or(|found| found.model.supports_images != Some(true)) {
        return current.clone();
    }
    BotModelChoice {
        vision_provider_id: Some(provider_id.to_owned()),
        vision_model_id: Some(model_id.to_owned()),
        ..current.clone()
    }
}

/// `sameBotModelChoice`: compares all four parts.
pub fn same_bot_model_choice(a: &BotModelChoice, b: &BotModelChoice) -> bool {
    a.provider_id == b.provider_id
        && a.model_id == b.model_id
        && a.vision_provider_id == b.vision_provider_id
        && a.vision_model_id == b.vision_model_id
}

/// The Full-access update a new Bot is created with. No model means no model keys.
pub struct BotFullAccess {
    pub access: BotAccessUpdate,
    pub has_model: bool,
}

/// `botFullAccess`.
pub fn bot_full_access(catalog: &BotCapabilityCatalog, choice: &BotModelChoice) -> BotFullAccess {
    let has_model = choice.provider_id.as_deref().is_some_and(|id| !id.is_empty())
        && choice.model_id.as_deref().is_some_and(|id| !id.is_empty());
    let has_vision = has_model
        && choice.vision_provider_id.as_deref().is_some_and(|id| !id.is_empty())
        && choice.vision_model_id.as_deref().is_some_and(|id| !id.is_empty());
    let access = BotAccessUpdate::Full {
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: true,
        provider_id: has_model.then(|| choice.provider_id.clone().unwrap_or_default()),
        model_id: has_model.then(|| choice.model_id.clone().unwrap_or_default()),
        // The create dialog names Web Search; creating the Bot grants it.
        web_search_enabled: Some(true),
        vision_model: if has_vision {
            VisionModelUpdate::Selection(crate::bot_access_draft::BotModelSelection::new(
                choice.vision_provider_id.clone().unwrap_or_default(),
                choice.vision_model_id.clone().unwrap_or_default(),
            ))
        } else {
            VisionModelUpdate::Omitted
        },
    };
    BotFullAccess { access, has_model }
}
