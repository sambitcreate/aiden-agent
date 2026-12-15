//! Bot access drafts and the shared capability vocabulary (`renderer/shared/bot-capabilities.ts`,
//! `renderer/main/bots/bot-access-draft.ts`): the renderer-safe catalog metadata, the access draft
//! the Bot editor saves, and Advanced → Tools ("Disable a tool") over the unchanged storage shape.

/// `BOT_WEB_SEARCH_CAPABILITY_LABEL`.
pub const BOT_WEB_SEARCH_CAPABILITY_LABEL: &str = "Web search";

/// `BotNoticeDecision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotNoticeDecision {
    ContinueFull,
    CustomizeFirst,
}

impl BotNoticeDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContinueFull => "continue_full",
            Self::CustomizeFirst => "customize_first",
        }
    }
}

/// `BotNoticeStatus`: the accepted Full Access notice, or one still awaiting acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotNoticeStatus {
    pub requires_acknowledgement: bool,
    pub accepted_at: Option<String>,
    pub accepted_decision: Option<BotNoticeDecision>,
}

impl BotNoticeStatus {
    /// A notice already accepted with `continue_full`.
    pub fn accepted_full() -> Self {
        Self {
            requires_acknowledgement: false,
            accepted_at: Some("2026-10-01T00:00:00.000Z".to_owned()),
            accepted_decision: Some(BotNoticeDecision::ContinueFull),
        }
    }

    /// A notice the person must acknowledge before saving.
    pub fn requires_acknowledgement() -> Self {
        Self { requires_acknowledgement: true, accepted_at: None, accepted_decision: None }
    }
}

/// `BotCapabilityOption`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCapabilityOption {
    /// Opaque, main-minted grant id. It is not a provider/server/skill id.
    pub id: String,
    pub label: String,
    pub available: bool,
    pub description: Option<String>,
}

impl BotCapabilityOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>, available: bool) -> Self {
        Self { id: id.into(), label: label.into(), available, description: None }
    }
}

/// `BotFileScopeKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotFileScopeKind {
    FullMac,
    BotHome,
    ApprovedLocation,
}

impl BotFileScopeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullMac => "full_mac",
            Self::BotHome => "bot_home",
            Self::ApprovedLocation => "approved_location",
        }
    }
}

/// `BotFileScopeOption`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotFileScopeOption {
    pub id: String,
    pub label: String,
    pub kind: BotFileScopeKind,
    pub available: bool,
    pub description: Option<String>,
}

impl BotFileScopeOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>, kind: BotFileScopeKind, available: bool) -> Self {
        Self { id: id.into(), label: label.into(), kind, available, description: None }
    }
}

/// `BotModelSelection`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BotModelSelection {
    pub provider_id: String,
    pub model_id: String,
}

impl BotModelSelection {
    pub fn new(provider_id: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self { provider_id: provider_id.into(), model_id: model_id.into() }
    }
}

/// `BotModelOption`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotModelOption {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub supports_images: Option<bool>,
}

impl BotModelOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>, available: bool) -> Self {
        Self { id: id.into(), label: label.into(), available, supports_images: None }
    }

    pub fn supports_images(mut self, supports: bool) -> Self {
        self.supports_images = Some(supports);
        self
    }
}

/// `BotProviderOption`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotProviderOption {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub models: Vec<BotModelOption>,
}

impl BotProviderOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>, available: bool, models: Vec<BotModelOption>) -> Self {
        Self { id: id.into(), label: label.into(), available, models }
    }
}

/// `BotCapabilityCatalog`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCapabilityCatalog {
    pub revision: String,
    pub providers: Vec<BotProviderOption>,
    pub file_scopes: Vec<BotFileScopeOption>,
    pub shell_available: bool,
    pub connections: Vec<BotCapabilityOption>,
    pub skills: Vec<BotCapabilityOption>,
    /// Omitted means enabled. False suppresses execution while saved grants remain dormant.
    pub skills_enabled: Option<bool>,
    pub other_capabilities: Vec<BotCapabilityOption>,
    pub notice: BotNoticeStatus,
}

impl Default for BotCapabilityCatalog {
    fn default() -> Self {
        Self {
            revision: String::new(),
            providers: Vec::new(),
            file_scopes: Vec::new(),
            shell_available: false,
            connections: Vec::new(),
            skills: Vec::new(),
            skills_enabled: None,
            other_capabilities: Vec::new(),
            notice: BotNoticeStatus::accepted_full(),
        }
    }
}

/// `BotCustomSelection` (a Custom Bot's exact positive grants).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotCustomAccess {
    pub provider_id: String,
    pub model_id: String,
    pub file_scope_ids: Vec<String>,
    pub shell_enabled: bool,
    pub connection_ids: Vec<String>,
    pub skill_ids: Vec<String>,
    pub other_capability_ids: Vec<String>,
}

/// Alias matching the TS type name.
pub type BotCustomSelection = BotCustomAccess;

/// `visionModel` on an update: omitted, cleared (`null`), or exact-bound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VisionModelUpdate {
    #[default]
    Omitted,
    Null,
    Selection(BotModelSelection),
}

impl VisionModelUpdate {
    pub fn as_optional(&self) -> Option<&BotModelSelection> {
        match self {
            Self::Selection(selection) => Some(selection),
            Self::Omitted | Self::Null => None,
        }
    }
}

/// `BotAccessUpdate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotAccessUpdate {
    Full {
        catalog_revision: String,
        confirmed_foreground: bool,
        provider_id: Option<String>,
        model_id: Option<String>,
        web_search_enabled: Option<bool>,
        vision_model: VisionModelUpdate,
    },
    Custom {
        catalog_revision: String,
        custom: BotCustomAccess,
        vision_model: VisionModelUpdate,
    },
}

impl BotAccessUpdate {
    pub const fn access_mode(&self) -> &'static str {
        match self {
            Self::Full { .. } => "full",
            Self::Custom { .. } => "custom",
        }
    }

    pub fn custom(&self) -> Option<&BotCustomAccess> {
        match self {
            Self::Custom { custom, .. } => Some(custom),
            Self::Full { .. } => None,
        }
    }

    pub fn web_search_enabled(&self) -> Option<bool> {
        match self {
            Self::Full { web_search_enabled, .. } => *web_search_enabled,
            Self::Custom { .. } => None,
        }
    }

    pub fn vision_model(&self) -> &VisionModelUpdate {
        match self {
            Self::Full { vision_model, .. } | Self::Custom { vision_model, .. } => vision_model,
        }
    }
}

/// `BotAccessView["access"]`: Full access, or Custom with its exact grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotAccessViewAccess {
    Full,
    Custom(BotCustomAccess),
}

impl BotAccessViewAccess {
    pub const fn access_mode(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Custom(_) => "custom",
        }
    }

    pub fn custom(&self) -> Option<&BotCustomAccess> {
        match self {
            Self::Custom(custom) => Some(custom),
            Self::Full => None,
        }
    }
}

/// `BotAccessState`: a Bot's access plus its current model selection (mirrored from the detail).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotAccessState {
    pub access: BotAccessViewAccess,
    pub model_selection: Option<BotModelSelection>,
    pub vision_model_selection: Option<BotModelSelection>,
    pub web_search_enabled: Option<bool>,
}

impl Default for BotAccessState {
    fn default() -> Self {
        Self {
            access: BotAccessViewAccess::Full,
            model_selection: None,
            vision_model_selection: None,
            web_search_enabled: None,
        }
    }
}

/// `BotEditorAccessDraft` / `BotAccessDraft`: one model selection shared by Full and Custom access.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotAccessDraft {
    pub uses_full_access: bool,
    /// Full Access Web Search grant. Custom access grants Web through otherCapabilityIds.
    pub web_search_enabled: bool,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub vision_provider_id: Option<String>,
    pub vision_model_id: Option<String>,
    pub file_scope_ids: Vec<String>,
    pub shell_enabled: bool,
    pub connection_ids: Vec<String>,
    pub skill_ids: Vec<String>,
    pub other_capability_ids: Vec<String>,
}

/// Alias matching the editor-save type name.
pub type BotEditorAccessDraft = BotAccessDraft;

/// `botFullAccessAccepted`.
pub fn bot_full_access_accepted(catalog: &BotCapabilityCatalog) -> bool {
    !catalog.notice.requires_acknowledgement
        && catalog.notice.accepted_decision == Some(BotNoticeDecision::ContinueFull)
}

/// `firstAvailableModel`.
pub fn first_available_model(catalog: &BotCapabilityCatalog) -> Option<BotModelSelection> {
    let provider = catalog
        .providers
        .iter()
        .find(|candidate| candidate.available && candidate.models.iter().any(|model| model.available))?;
    let model = provider.models.iter().find(|candidate| candidate.available)?;
    Some(BotModelSelection::new(provider.id.clone(), model.id.clone()))
}

/// `firstAvailableVisionModel`: the preferred provider first, then catalog order.
pub fn first_available_vision_model(
    catalog: &BotCapabilityCatalog,
    preferred_provider_id: Option<&str>,
) -> Option<BotModelSelection> {
    let providers = catalog
        .providers
        .iter()
        .filter(|provider| Some(provider.id.as_str()) == preferred_provider_id)
        .chain(catalog.providers.iter().filter(|provider| Some(provider.id.as_str()) != preferred_provider_id));
    for provider in providers {
        if !provider.available {
            continue;
        }
        if let Some(model) =
            provider.models.iter().find(|candidate| candidate.available && candidate.supports_images == Some(true))
        {
            return Some(BotModelSelection::new(provider.id.clone(), model.id.clone()));
        }
    }
    None
}

/// `accessDraftFromState`.
pub fn access_draft_from_state(state: Option<&BotAccessState>, catalog: &BotCapabilityCatalog) -> BotAccessDraft {
    let fallback = first_available_model(catalog);
    let selected = state.and_then(|state| state.model_selection.as_ref()).filter(|selection| {
        catalog.providers.iter().any(|provider| {
            provider.id == selection.provider_id && provider.models.iter().any(|model| model.id == selection.model_id)
        })
    });
    let provider_id =
        selected.map(|selection| selection.provider_id.as_str()).or(fallback.as_ref().map(|f| f.provider_id.as_str()));
    let model_id =
        selected.map(|selection| selection.model_id.as_str()).or(fallback.as_ref().map(|f| f.model_id.as_str()));
    let selected_model = provider_id
        .and_then(|pid| catalog.providers.iter().find(|provider| provider.id == pid))
        .and_then(|provider| provider.models.iter().find(|model| Some(model.id.as_str()) == model_id));
    let selected_provider_id = provider_id;
    let vision_fallback = if selected_model.is_some_and(|model| model.supports_images == Some(true)) {
        None
    } else {
        first_available_vision_model(catalog, selected_provider_id)
    };
    let vision_selected = state
        .and_then(|state| state.vision_model_selection.as_ref())
        .filter(|selection| {
            catalog.providers.iter().any(|provider| {
                provider.id == selection.provider_id
                    && provider
                        .models
                        .iter()
                        .any(|model| model.id == selection.model_id && model.supports_images == Some(true))
            })
        })
        .cloned()
        .or(vision_fallback);
    let custom = state.and_then(|state| state.access.custom());
    BotAccessDraft {
        uses_full_access: state.is_some_and(|state| matches!(state.access, BotAccessViewAccess::Full)),
        // A Bot with no saved access yet starts with Web Search, as a new Bot does.
        web_search_enabled: match state {
            Some(state) => state.web_search_enabled == Some(true),
            None => true,
        },
        provider_id: selected
            .map(|selection| selection.provider_id.clone())
            .or_else(|| fallback.as_ref().map(|f| f.provider_id.clone())),
        model_id: selected
            .map(|selection| selection.model_id.clone())
            .or_else(|| fallback.as_ref().map(|f| f.model_id.clone())),
        vision_provider_id: vision_selected.as_ref().map(|selection| selection.provider_id.clone()),
        vision_model_id: vision_selected.as_ref().map(|selection| selection.model_id.clone()),
        file_scope_ids: custom.map_or_else(Vec::new, |custom| custom.file_scope_ids.clone()),
        shell_enabled: custom.is_some_and(|custom| custom.shell_enabled),
        connection_ids: custom.map_or_else(Vec::new, |custom| custom.connection_ids.clone()),
        skill_ids: custom.map_or_else(Vec::new, |custom| custom.skill_ids.clone()),
        other_capability_ids: custom.map_or_else(Vec::new, |custom| custom.other_capability_ids.clone()),
    }
}

/// `buildBotAccessUpdate`: the saved update for `draft` against `catalog`'s current choices.
pub fn build_bot_access_update(
    draft: &BotAccessDraft,
    catalog: &BotCapabilityCatalog,
) -> Result<BotAccessUpdate, String> {
    let provider = draft
        .provider_id
        .as_deref()
        .and_then(|id| catalog.providers.iter().find(|candidate| candidate.id == id))
        .filter(|provider| provider.available)
        .ok_or_else(|| "Choose an available provider and model for this bot.".to_owned())?;
    let model = draft
        .model_id
        .as_deref()
        .and_then(|id| provider.models.iter().find(|candidate| candidate.id == id))
        .filter(|model| model.available)
        .ok_or_else(|| "Choose an available provider and model for this bot.".to_owned())?;
    let vision_provider = draft
        .vision_provider_id
        .as_deref()
        .and_then(|id| catalog.providers.iter().find(|candidate| candidate.id == id));
    let vision_model = draft.vision_model_id.as_deref().and_then(|id| {
        vision_provider.and_then(|provider| provider.models.iter().find(|candidate| candidate.id == id))
    });
    let reads_images = model.supports_images == Some(true);
    if !reads_images
        && !(vision_provider.is_some_and(|provider| provider.available)
            && vision_model.is_some_and(|model| model.available && model.supports_images == Some(true)))
    {
        return Err("Choose an available vision model for photos and screenshots.".to_owned());
    }
    let vision_selection = if reads_images {
        VisionModelUpdate::Null
    } else {
        VisionModelUpdate::Selection(BotModelSelection::new(
            vision_provider.map_or_else(String::new, |p| p.id.clone()),
            vision_model.map_or_else(String::new, |m| m.id.clone()),
        ))
    };
    if draft.uses_full_access {
        if !bot_full_access_accepted(catalog) {
            return Err("Review the Full Access notice before saving.".to_owned());
        }
        return Ok(BotAccessUpdate::Full {
            catalog_revision: catalog.revision.clone(),
            confirmed_foreground: true,
            provider_id: Some(provider.id.clone()),
            model_id: Some(model.id.clone()),
            web_search_enabled: Some(draft.web_search_enabled),
            vision_model: vision_selection,
        });
    }
    let assert_available = |options: &[BotCapabilityOption], selected: &[String], label: &str| -> Result<(), String> {
        for id in selected {
            if !options.iter().any(|option| option.id == *id && option.available) {
                return Err(format!("A selected {label} is no longer available. Review the access choices."));
            }
        }
        Ok(())
    };
    let file_scope_options: Vec<BotCapabilityOption> = catalog
        .file_scopes
        .iter()
        .map(|scope| BotCapabilityOption::new(scope.id.clone(), scope.label.clone(), scope.available))
        .collect();
    assert_available(&file_scope_options, &draft.file_scope_ids, "file access")?;
    assert_available(&catalog.connections, &draft.connection_ids, "connection")?;
    let skill_options: Vec<BotCapabilityOption> = catalog
        .skills
        .iter()
        .map(|option| {
            let mut mapped = option.clone();
            if catalog.skills_enabled == Some(false) {
                mapped.available = true;
            }
            mapped
        })
        .collect();
    assert_available(&skill_options, &draft.skill_ids, "skill")?;
    assert_available(&catalog.other_capabilities, &draft.other_capability_ids, "capability")?;
    if draft.shell_enabled && !catalog.shell_available {
        return Err("Run commands is not currently available on this device.".to_owned());
    }
    if !bot_file_scope_selection_is_coherent(&draft.file_scope_ids, &catalog.file_scopes) {
        return Err(bot_file_scope_selection_guidance(None));
    }
    Ok(BotAccessUpdate::Custom {
        catalog_revision: catalog.revision.clone(),
        custom: BotCustomAccess {
            provider_id: provider.id.clone(),
            model_id: model.id.clone(),
            file_scope_ids: draft.file_scope_ids.clone(),
            shell_enabled: draft.shell_enabled,
            connection_ids: draft.connection_ids.clone(),
            skill_ids: draft.skill_ids.clone(),
            other_capability_ids: draft.other_capability_ids.clone(),
        },
        vision_model: vision_selection,
    })
}

fn same_id_set(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().all(|id| right.contains(id))
}

/// `botAccessDiffers`: whether saving `update` would change the Bot's access or model.
pub fn bot_access_differs(update: &BotAccessUpdate, state: Option<&BotAccessState>) -> bool {
    let Some(state) = state else { return true };
    if update.access_mode() != state.access.access_mode() {
        return true;
    }
    let same_model = |selection: Option<&BotModelSelection>, provider: Option<&str>, model: Option<&str>| {
        selection.and_then(|s| Some((s.provider_id.as_str(), s.model_id.as_str()))) == provider.zip(model)
    };
    match update {
        BotAccessUpdate::Full { provider_id, model_id, web_search_enabled, vision_model, .. } => {
            if !same_model(state.model_selection.as_ref(), provider_id.as_deref(), model_id.as_deref()) {
                return true;
            }
            if let Some(enabled) = web_search_enabled
                && *enabled != (state.web_search_enabled == Some(true))
            {
                return true;
            }
            let selection = vision_model.as_optional();
            let current = state.vision_model_selection.as_ref();
            return current.map(|s| (&s.provider_id, &s.model_id)) != selection.map(|s| (&s.provider_id, &s.model_id));
        }
        BotAccessUpdate::Custom { custom: next, vision_model, .. } => {
            let BotAccessViewAccess::Custom(current) = &state.access else { return true };
            if current.provider_id != next.provider_id
                || current.model_id != next.model_id
                || current.shell_enabled != next.shell_enabled
                || !same_id_set(&current.file_scope_ids, &next.file_scope_ids)
                || !same_id_set(&current.connection_ids, &next.connection_ids)
                || !same_id_set(&current.skill_ids, &next.skill_ids)
                || !same_id_set(&current.other_capability_ids, &next.other_capability_ids)
            {
                return true;
            }
            let selection = vision_model.as_optional();
            let selected = state.vision_model_selection.as_ref();
            selected.map(|s| (&s.provider_id, &s.model_id)) != selection.map(|s| (&s.provider_id, &s.model_id))
        }
    }
}

// ---------------------------------------------------------------------------
// Advanced → Tools (plan §3.5): "Disable a tool" instead of the Everything /
// Only what I choose picker. Storage is unchanged: an Everything Bot is Full
// access, and a Bot with a tool turned off is Custom access with the rest on.

/// `BotToolKey`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotToolKey {
    ConnectionIds,
    SkillIds,
    OtherCapabilityIds,
    Shell,
    WebSearch,
}

impl BotToolKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ConnectionIds => "connectionIds",
            Self::SkillIds => "skillIds",
            Self::OtherCapabilityIds => "otherCapabilityIds",
            Self::Shell => "shell",
            Self::WebSearch => "webSearch",
        }
    }
}

/// `BotTool`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotTool {
    pub key: BotToolKey,
    /// The grant id; "shell" and "web" for the two switches.
    pub id: String,
    pub label: String,
    /// "Connected apps", "Skills", "More".
    pub group: &'static str,
    pub description: Option<String>,
}

/// The tool fields an action names (`Pick<BotTool, "key" | "id">`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotToolRef {
    pub key: BotToolKey,
    pub id: String,
}

impl BotToolRef {
    pub fn new(key: BotToolKey, id: impl Into<String>) -> Self {
        Self { key, id: id.into() }
    }
}

impl From<&BotTool> for BotToolRef {
    fn from(tool: &BotTool) -> Self {
        Self { key: tool.key, id: tool.id.clone() }
    }
}

fn is_web(option: &BotCapabilityOption) -> bool {
    option.label == BOT_WEB_SEARCH_CAPABILITY_LABEL
}

fn tool_options(catalog: &BotCapabilityCatalog, draft: &BotAccessDraft) -> Vec<BotTool> {
    let skills_available = |option: &BotCapabilityOption| option.available || catalog.skills_enabled == Some(false);
    let mut tools = Vec::new();
    for option in catalog.connections.iter().filter(|option| option.available) {
        tools.push(BotTool {
            key: BotToolKey::ConnectionIds,
            id: option.id.clone(),
            label: option.label.clone(),
            group: "Connected apps",
            description: option.description.clone(),
        });
    }
    for option in catalog.skills.iter().filter(|option| skills_available(option)) {
        tools.push(BotTool {
            key: BotToolKey::SkillIds,
            id: option.id.clone(),
            label: option.label.clone(),
            group: "Skills",
            description: option.description.clone(),
        });
    }
    for option in catalog
        .other_capabilities
        .iter()
        .filter(|option| option.available && !(draft.uses_full_access && is_web(option)))
    {
        tools.push(BotTool {
            key: BotToolKey::OtherCapabilityIds,
            id: option.id.clone(),
            label: option.label.clone(),
            group: "More",
            description: option.description.clone(),
        });
    }
    if catalog.shell_available {
        tools.push(BotTool {
            key: BotToolKey::Shell,
            id: "shell".to_owned(),
            label: "Run commands".to_owned(),
            group: "More",
            description: Some("Commands in Terminal on this Mac".to_owned()),
        });
    }
    // In Full access, Web search is its own switch; in Custom it is one of the capabilities above.
    if draft.uses_full_access {
        tools.push(BotTool {
            key: BotToolKey::WebSearch,
            id: "web".to_owned(),
            label: BOT_WEB_SEARCH_CAPABILITY_LABEL.to_owned(),
            group: "More",
            description: Some("Look things up with Aiden’s Web Search".to_owned()),
        });
    }
    tools
}

fn tool_is_on(draft: &BotAccessDraft, tool: &BotTool) -> bool {
    match tool.key {
        BotToolKey::WebSearch => draft.web_search_enabled,
        _ if draft.uses_full_access => true,
        BotToolKey::Shell => draft.shell_enabled,
        BotToolKey::ConnectionIds => draft.connection_ids.contains(&tool.id),
        BotToolKey::SkillIds => draft.skill_ids.contains(&tool.id),
        BotToolKey::OtherCapabilityIds => draft.other_capability_ids.contains(&tool.id),
    }
}

/// `botToolsOf`: what this Bot can use and what is off, from the same draft the save sends.
pub fn bot_tools_of(catalog: &BotCapabilityCatalog, draft: &BotAccessDraft) -> BotTools {
    let mut on = Vec::new();
    let mut off = Vec::new();
    for tool in tool_options(catalog, draft) {
        if tool_is_on(draft, &tool) {
            on.push(tool);
        } else {
            off.push(tool);
        }
    }
    BotTools { on, off }
}

/// `{ on, off }` from [`bot_tools_of`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotTools {
    pub on: Vec<BotTool>,
    pub off: Vec<BotTool>,
}

/// `disableBotTool`: turn one tool off. An Everything Bot becomes Custom access with every other
/// tool still on and the widest file access it can name (the whole Mac when offered), so turning a
/// tool off only ever narrows what it can reach.
pub fn disable_bot_tool(catalog: &BotCapabilityCatalog, draft: &BotAccessDraft, tool: &BotToolRef) -> BotAccessDraft {
    if tool.key == BotToolKey::WebSearch {
        return if draft.uses_full_access {
            BotAccessDraft { web_search_enabled: false, ..draft.clone() }
        } else {
            draft.clone()
        };
    }
    let mut next = draft.clone();
    if draft.uses_full_access {
        let whole = catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::FullMac && scope.available);
        let home = catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome && scope.available);
        let file_scope_ids = if let Some(whole) = whole {
            vec![whole.id.clone()]
        } else if let Some(home) = home {
            let mut ids = vec![home.id.clone()];
            ids.extend(
                catalog
                    .file_scopes
                    .iter()
                    .filter(|scope| scope.kind == BotFileScopeKind::ApprovedLocation && scope.available)
                    .map(|scope| scope.id.clone()),
            );
            ids
        } else {
            Vec::new()
        };
        next = BotAccessDraft {
            uses_full_access: false,
            file_scope_ids,
            shell_enabled: catalog.shell_available,
            connection_ids: catalog
                .connections
                .iter()
                .filter(|option| option.available)
                .map(|option| option.id.clone())
                .collect(),
            skill_ids: catalog
                .skills
                .iter()
                .filter(|option| option.available || catalog.skills_enabled == Some(false))
                .map(|option| option.id.clone())
                .collect(),
            // Web search stays as it was: on only if it was on.
            other_capability_ids: catalog
                .other_capabilities
                .iter()
                .filter(|option| option.available && (draft.web_search_enabled || !is_web(option)))
                .map(|option| option.id.clone())
                .collect(),
            ..draft.clone()
        };
    }
    if tool.key == BotToolKey::Shell {
        return BotAccessDraft { shell_enabled: false, ..next };
    }
    match tool.key {
        BotToolKey::ConnectionIds => next.connection_ids.retain(|id| id != &tool.id),
        BotToolKey::SkillIds => next.skill_ids.retain(|id| id != &tool.id),
        BotToolKey::OtherCapabilityIds => next.other_capability_ids.retain(|id| id != &tool.id),
        BotToolKey::Shell | BotToolKey::WebSearch => {}
    }
    next
}

/// `enableBotTool`: turn one tool back on. It never turns a Custom Bot back into Everything.
pub fn enable_bot_tool(draft: &BotAccessDraft, tool: &BotToolRef) -> BotAccessDraft {
    if tool.key == BotToolKey::WebSearch {
        return if draft.uses_full_access {
            BotAccessDraft { web_search_enabled: true, ..draft.clone() }
        } else {
            draft.clone()
        };
    }
    if draft.uses_full_access {
        return draft.clone();
    }
    if tool.key == BotToolKey::Shell {
        return BotAccessDraft { shell_enabled: true, ..draft.clone() };
    }
    let mut next = draft.clone();
    let list = match tool.key {
        BotToolKey::ConnectionIds => &mut next.connection_ids,
        BotToolKey::SkillIds => &mut next.skill_ids,
        BotToolKey::OtherCapabilityIds => &mut next.other_capability_ids,
        BotToolKey::Shell | BotToolKey::WebSearch => return next,
    };
    if !list.contains(&tool.id) {
        list.push(tool.id.clone());
    }
    next
}

/// `localComputerNoun`: "Mac" on macOS (`darwin`), "computer" on Linux and anything else.
pub fn local_computer_noun(platform: Option<&str>) -> &'static str {
    if platform == Some("darwin") { "Mac" } else { "computer" }
}

fn runtime_platform() -> Option<&'static str> {
    match aiden_core::Platform::current() {
        aiden_core::Platform::MacOs => Some("darwin"),
        aiden_core::Platform::Linux => Some("linux"),
        aiden_core::Platform::Other => None,
    }
}

/// `botFullComputerLabel`: "Full Mac" on macOS, "Full computer" elsewhere.
pub fn bot_full_computer_label(platform: Option<&str>) -> String {
    format!("Full {}", local_computer_noun(platform))
}

/// `botFileScopeSelectionGuidance`.
pub fn bot_file_scope_selection_guidance(platform: Option<&str>) -> String {
    let platform = match platform {
        Some(platform) => Some(platform),
        None => runtime_platform(),
    };
    format!(
        "Choose {}, Bot folder, approved locations with the Bot folder, or Files Off.",
        bot_full_computer_label(platform)
    )
}

/// `BOT_FILE_SCOPE_SELECTION_GUIDANCE`: the guidance for the platform this code runs on.
pub fn bot_file_scope_selection_guidance_current() -> String {
    bot_file_scope_selection_guidance(None)
}

/// `botFileScopeSelectionIsCoherent`: true when Custom file scopes match the binder's grant rules.
pub fn bot_file_scope_selection_is_coherent(file_scope_ids: &[String], file_scopes: &[BotFileScopeOption]) -> bool {
    let mut kinds = Vec::with_capacity(file_scope_ids.len());
    for id in file_scope_ids {
        let Some(scope) = file_scopes.iter().find(|scope| scope.id == *id) else { return false };
        kinds.push(scope.kind);
    }
    let full_mac = kinds.iter().filter(|kind| **kind == BotFileScopeKind::FullMac).count();
    let bot_home = kinds.iter().filter(|kind| **kind == BotFileScopeKind::BotHome).count();
    let approved = kinds.iter().filter(|kind| **kind == BotFileScopeKind::ApprovedLocation).count();
    if full_mac > 0 {
        return full_mac == 1 && kinds.len() == 1;
    }
    if approved > 0 {
        return bot_home == 1;
    }
    bot_home <= 1
}
