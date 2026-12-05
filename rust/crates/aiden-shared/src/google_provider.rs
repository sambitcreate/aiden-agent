//! `renderer/shared/google-provider.ts`: provider id migrations.

/// `AZURE_PROVIDER_ID`.
pub const AZURE_PROVIDER_ID: &str = "azure";
/// `LEGACY_AZURE_PROVIDER_ID`.
pub const LEGACY_AZURE_PROVIDER_ID: &str = "azure-openai-responses";
/// `GOOGLE_PROVIDER_ID`.
pub const GOOGLE_PROVIDER_ID: &str = "google";
/// `LEGACY_GEMINI_PROVIDER_ID`.
pub const LEGACY_GEMINI_PROVIDER_ID: &str = "gemini";
/// `MOONSHOT_AI_PROVIDER_ID`.
pub const MOONSHOT_AI_PROVIDER_ID: &str = "moonshotai";
/// `LEGACY_MOONSHOT_PROVIDER_ID`.
pub const LEGACY_MOONSHOT_PROVIDER_ID: &str = "moonshot";

/// `migrateLegacyPiProviderId`: remap legacy Pi chat-provider ids, keep everything else.
pub fn migrate_legacy_pi_provider_id(provider_id: Option<&str>) -> Option<&str> {
    match provider_id {
        Some(LEGACY_AZURE_PROVIDER_ID) => Some(AZURE_PROVIDER_ID),
        Some(LEGACY_GEMINI_PROVIDER_ID) => Some(GOOGLE_PROVIDER_ID),
        Some(LEGACY_MOONSHOT_PROVIDER_ID) => Some(MOONSHOT_AI_PROVIDER_ID),
        other => other,
    }
}

/// `migrateLegacyGoogleProviderId`.
pub fn migrate_legacy_google_provider_id(provider_id: Option<&str>) -> Option<&str> {
    if provider_id == Some(LEGACY_GEMINI_PROVIDER_ID) { Some(GOOGLE_PROVIDER_ID) } else { provider_id }
}

/// `isSelectableGoogleCatalogModel`: the Google chat catalog excludes legacy families.
pub fn is_selectable_google_catalog_model(model_id: &str) -> bool {
    let lower = model_id.to_lowercase();
    let id = lower.strip_prefix("models/").unwrap_or(&lower);
    !["gemini-2.5", "gemini-2.0", "gemini-1.5"]
        .iter()
        .any(|family| id.strip_prefix(family).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_ids_migrate_and_others_pass_through() {
        assert_eq!(migrate_legacy_pi_provider_id(Some("gemini")), Some("google"));
        assert_eq!(migrate_legacy_pi_provider_id(Some("moonshot")), Some("moonshotai"));
        assert_eq!(migrate_legacy_pi_provider_id(Some("azure-openai-responses")), Some("azure"));
        assert_eq!(migrate_legacy_pi_provider_id(Some("openai")), Some("openai"));
        assert_eq!(migrate_legacy_pi_provider_id(None), None);
        assert!(!is_selectable_google_catalog_model("models/Gemini-2.5-pro"));
        assert!(!is_selectable_google_catalog_model("gemini-1.5"));
        assert!(is_selectable_google_catalog_model("gemini-2.50"));
        assert!(is_selectable_google_catalog_model("gemini-3-pro"));
    }
}
