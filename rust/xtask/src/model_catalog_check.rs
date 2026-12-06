//! The release model-catalog check (port of `scripts/model-catalog-check-core.ts`).
//!
//! Compares each built-in provider's bundled model list with the live list pi.dev serves and says
//! plainly what is missing. It only warns; a release never waits on it.

use std::collections::BTreeSet;

/// What pi.dev served for one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveCatalog {
    /// The live list.
    Models(Vec<String>),
    /// pi.dev serves no list for this provider (404/501).
    None,
    /// The live list asks for a newer Pi than Aiden pins.
    NeedsPi(String),
    /// The request failed.
    Error(String),
}

/// One provider's comparison.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderCatalogCheck {
    /// The provider id.
    pub provider_id: String,
    /// Live on pi.dev but not in Aiden's bundled list.
    pub missing: Vec<String>,
    /// In Aiden's bundled list but gone from pi.dev.
    pub retired: Vec<String>,
    /// The Pi version the live list needs, when it asks for a newer one.
    pub needs_pi: Option<String>,
    /// The request error, when the live list could not be read.
    pub error: Option<String>,
}

fn sorted_unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let set: BTreeSet<String> = ids.into_iter().collect();
    set.into_iter().collect()
}

/// Compare one provider's bundled ids with its live catalog.
#[must_use]
pub fn check_provider_catalog(provider_id: &str, bundled_ids: &[String], live: &LiveCatalog) -> ProviderCatalogCheck {
    let base = ProviderCatalogCheck { provider_id: provider_id.to_owned(), ..ProviderCatalogCheck::default() };
    match live {
        LiveCatalog::None => base,
        LiveCatalog::NeedsPi(version) => ProviderCatalogCheck { needs_pi: Some(version.clone()), ..base },
        LiveCatalog::Error(message) => ProviderCatalogCheck { error: Some(message.clone()), ..base },
        LiveCatalog::Models(live_ids) => {
            let bundled: BTreeSet<&String> = bundled_ids.iter().collect();
            let live_set: BTreeSet<&String> = live_ids.iter().collect();
            ProviderCatalogCheck {
                missing: sorted_unique(live_set.iter().filter(|id| !bundled.contains(*id)).map(|id| (*id).clone())),
                retired: sorted_unique(bundled.iter().filter(|id| !live_set.contains(*id)).map(|id| (*id).clone())),
                ..base
            }
        }
    }
}

/// The rendered report and the CI warning lines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CatalogCheckReport {
    /// Whether Aiden's bundled lists are behind for any provider.
    pub outdated: bool,
    /// The Markdown report.
    pub markdown: String,
    /// One line per provider that needs attention, for CI warning annotations.
    pub warnings: Vec<String>,
}

const LIST_LIMIT: usize = 12;

fn list_ids(ids: &[String]) -> String {
    let shown = ids.iter().take(LIST_LIMIT).map(|id| format!("`{id}`")).collect::<Vec<_>>().join(", ");
    if ids.len() > LIST_LIMIT { format!("{shown} and {} more", ids.len() - LIST_LIMIT) } else { shown }
}

/// Render the check results as Markdown plus one warning line per provider that is behind.
#[must_use]
pub fn format_catalog_report(checks: &[ProviderCatalogCheck], pi_version: &str) -> CatalogCheckReport {
    let behind: Vec<&ProviderCatalogCheck> =
        checks.iter().filter(|check| !check.missing.is_empty() || check.needs_pi.is_some()).collect();
    let retired: Vec<&ProviderCatalogCheck> = checks.iter().filter(|check| !check.retired.is_empty()).collect();
    let failed: Vec<&ProviderCatalogCheck> = checks.iter().filter(|check| check.error.is_some()).collect();
    let warnings = behind
        .iter()
        .map(|check| {
            if let Some(version) = &check.needs_pi {
                format!("{}: the live model list needs Pi {version} (Aiden pins {pi_version}).", check.provider_id)
            } else {
                let count = check.missing.len();
                let suffix = if count == 1 { "" } else { "s" };
                format!(
                    "{}: {count} model{suffix} missing from Aiden's built-in list: {}",
                    check.provider_id,
                    check.missing.join(", ")
                )
            }
        })
        .collect();
    let mut lines = vec!["## Model catalog check".to_owned(), String::new()];
    if behind.is_empty() {
        lines.push(format!(
            "Aiden's built-in model lists (Pi {pi_version}) include every model pi.dev lists for {} providers.",
            checks.len() - failed.len()
        ));
    } else {
        let provider_suffix = if behind.len() == 1 { "" } else { "s" };
        lines.push(format!(
            "Aiden's built-in model lists (Pi {pi_version}) are behind for {} provider{provider_suffix}. People still get these models from the live list once Aiden refreshes it, but upgrading Pi brings them in from the first launch.",
            behind.len()
        ));
        lines.push(String::new());
        lines.push("| Provider | Missing from Aiden |".to_owned());
        lines.push("|---|---|".to_owned());
        for check in &behind {
            let cell = match &check.needs_pi {
                Some(version) => format!("Live list needs Pi {version}"),
                None => list_ids(&check.missing),
            };
            lines.push(format!("| {} | {cell} |", check.provider_id));
        }
    }
    if !retired.is_empty() {
        let count: usize = retired.iter().map(|check| check.retired.len()).sum();
        let model_suffix = if count == 1 { "" } else { "s" };
        let verb = if count == 1 { "is" } else { "are" };
        lines.push(String::new());
        lines.push("<details>".to_owned());
        lines.push(format!(
            "<summary>{count} built-in model{model_suffix} {verb} gone from pi.dev (chats that use them keep working)</summary>"
        ));
        lines.push(String::new());
        for check in &retired {
            lines.push(format!("- {}: {}", check.provider_id, list_ids(&check.retired)));
        }
        lines.push(String::new());
        lines.push("</details>".to_owned());
    }
    if !failed.is_empty() {
        lines.push(String::new());
        let detail = failed
            .iter()
            .map(|check| format!("{} ({})", check.provider_id, check.error.as_deref().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Couldn't check: {detail}."));
    }
    let mut markdown = lines.join("\n");
    markdown.push('\n');
    CatalogCheckReport { outdated: !behind.is_empty(), markdown, warnings }
}
