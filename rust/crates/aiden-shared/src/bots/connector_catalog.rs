//! The connector catalog subset shared with Bot connection suggestions
//! (`renderer/shared/connector-catalog.ts`).

/// `ConnectorUnavailable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectorUnavailable {
    /// Why the connector cannot be set up yet.
    pub reason: &'static str,
    /// Catalog id of a connector that does the same job.
    pub alternative_id: Option<&'static str>,
}

/// A catalog entry as Bot suggestions and pickers read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectorCatalogEntry {
    /// Catalog id.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Availability; `None` means available.
    pub availability: Option<ConnectorUnavailable>,
    /// Whether this connector is served by a Mac app on this device.
    pub mac_app: bool,
}

/// `COMPOSIO_APPS`.
pub const COMPOSIO_APPS: [(&str, &str); 6] = [
    ("gmail", "Gmail"),
    ("google-calendar", "Google Calendar"),
    ("outlook-email", "Outlook Email"),
    ("outlook-calendar", "Outlook Calendar"),
    ("slack", "Slack"),
    ("teams", "Teams"),
];

const FIGMA_UNAVAILABLE: Option<ConnectorUnavailable> = Some(ConnectorUnavailable {
    reason: "Figma only lets approved apps connect to its hosted server, and Aiden isn’t approved yet. Use Figma Desktop instead.",
    alternative_id: Some("figma-desktop"),
});

/// `CONNECTOR_CATALOG`, in the catalog's own order.
pub const CONNECTOR_CATALOG: &[ConnectorCatalogEntry] = &[
    ConnectorCatalogEntry { id: "composio", name: "Composio", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "linear", name: "Linear", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "atlassian-rovo", name: "Atlassian Rovo", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "canva", name: "Canva", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "figma", name: "Figma", availability: FIGMA_UNAVAILABLE, mac_app: false },
    ConnectorCatalogEntry { id: "figma-desktop", name: "Figma Desktop", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "imcp", name: "iMCP", availability: None, mac_app: true },
    ConnectorCatalogEntry { id: "stripe", name: "Stripe", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "vercel", name: "Vercel", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "github", name: "GitHub", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "notion", name: "Notion", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "cloudflare", name: "Cloudflare", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "sentry", name: "Sentry", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "granola", name: "Granola", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "monday-com", name: "monday.com", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "supabase", name: "Supabase", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "datadog", name: "Datadog (Preview)", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "airtable", name: "Airtable", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "posthog", name: "PostHog", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "dropbox", name: "Dropbox", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "clickup", name: "ClickUp", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "consensus", name: "Consensus", availability: None, mac_app: false },
    ConnectorCatalogEntry { id: "higgsfield", name: "Higgsfield", availability: None, mac_app: false },
];

/// `getConnectorCatalogEntry`.
pub fn get_connector_catalog_entry(id: &str) -> Option<&'static ConnectorCatalogEntry> {
    CONNECTOR_CATALOG.iter().find(|entry| entry.id == id)
}

/// `isConnectorAvailable`.
pub fn is_connector_available(entry: &ConnectorCatalogEntry) -> bool {
    entry.availability.is_none()
}
