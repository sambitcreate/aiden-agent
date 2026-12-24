//! `renderer/shared/connector-catalog.ts`: Aiden's connector catalog — the hosted (and a few
//! local) MCP servers Aiden can connect to with a stored API key, a browser sign-in, or no
//! credential at all. Maintained by hand; nothing is fetched.

/// The one name the desktop's MCP connections give a server (`AIDEN_MCP_CLIENT_NAME`).
pub const AIDEN_MCP_CLIENT_NAME: &str = "aiden-agent";

/// A Mac app that serves MCP over stdio from a command inside its bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorMacApp {
    /// The app bundle, looked up in /Applications and then ~/Applications.
    pub bundle_name: String,
    /// CFBundleIdentifier an installed copy must declare.
    pub bundle_id: String,
    /// The running app's process name; its server only answers while the app is open.
    pub process_name: String,
    /// The stdio server, relative to the bundle.
    pub server_path: String,
    /// Where people get the app.
    pub download_url: String,
    /// Oldest macOS the app runs on, as its vendor states it.
    pub minimum_macos: String,
    /// Setup step: where in the app the person chooses what Aiden may use.
    pub choose_access: String,
    /// Shown after a failed connection.
    pub troubleshooting: String,
}

/// `McpPresetAuth`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpPresetAuth {
    /// A stored header value.
    ApiKey {
        /// Header the key is sent in.
        header_name: String,
        /// Label shown in the settings field.
        key_label: String,
        /// Help link for obtaining a key.
        key_help_url: String,
        /// Prepended to the stored key when the vendor needs a scheme.
        header_value_prefix: Option<String>,
    },
    /// Browser sign-in (MCP OAuth) as "Aiden Agent".
    OAuth,
    /// No credential: a server running on this device.
    None,
}

impl McpPresetAuth {
    /// `auth.kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ApiKey { .. } => "apiKey",
            Self::OAuth => "oauth",
            Self::None => "none",
        }
    }
}

/// A connector Aiden cannot connect to yet, with its reason and alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorUnavailable {
    /// Why it cannot connect.
    pub reason: String,
    /// Catalog id of a connector that does the same job.
    pub alternative_id: Option<String>,
}

/// Self-hosted endpoint option offered alongside a connector's hosted Cloud server
/// (`ConnectorSelfHostedOption`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorSelfHostedOption {
    /// Radio title for the hosted Cloud server.
    pub cloud_label: String,
    /// Radio description for the hosted Cloud server.
    pub cloud_description: String,
    /// Radio title for a self-hosted server.
    pub self_hosted_label: String,
    /// Radio description for a self-hosted server.
    pub self_hosted_description: String,
    /// Placeholder for the self-hosted URL input.
    pub url_placeholder: String,
    /// Help text under the self-hosted URL input.
    pub url_description: String,
    /// Path appended when the person enters a bare instance origin (e.g. `"/mcp"`).
    pub default_path: Option<String>,
    /// Label for the Cloud API key field.
    pub cloud_key_label: Option<String>,
    /// Placeholder for the Cloud API key field.
    pub cloud_key_placeholder: Option<String>,
    /// Label for the self-hosted API key field.
    pub self_hosted_key_label: Option<String>,
    /// Placeholder for the self-hosted API key field.
    pub self_hosted_key_placeholder: Option<String>,
    /// Documentation link in Cloud mode (defaults to `docs_url`).
    pub cloud_docs_url: Option<String>,
    /// Documentation link in self-hosted mode (defaults to `docs_url`).
    pub self_hosted_docs_url: Option<String>,
    /// Help link under the API key input in self-hosted mode.
    pub self_hosted_key_help_url: Option<String>,
    /// Link text for the self-hosted key help link.
    pub self_hosted_key_help_label: Option<String>,
}

/// `ConnectorCatalogEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorCatalogEntry {
    /// Catalog id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// One-line description.
    pub tagline: String,
    /// Vendor line.
    pub vendor: String,
    /// Category.
    pub category: String,
    /// Vendor documentation.
    pub docs_url: String,
    /// Set when the connector cannot be set up.
    pub availability: Option<ConnectorUnavailable>,
    /// Default Streamable HTTP endpoint.
    pub url: Option<String>,
    /// Authentication.
    pub auth: McpPresetAuth,
    /// Runs on this device (plain HTTP on loopback only).
    pub local: bool,
    /// Optional self-hosted server configuration alongside the hosted Cloud endpoint.
    pub self_hosted: Option<ConnectorSelfHostedOption>,
    /// Served by a Mac app (stdio).
    pub mac_app: Option<ConnectorMacApp>,
}

impl ConnectorCatalogEntry {
    /// Whether this connector can be set up now (`isConnectorAvailable`).
    pub fn is_available(&self) -> bool {
        self.availability.is_none()
    }

    /// Whether this device offers the connector at all (`isConnectorOffered`).
    pub fn is_offered(&self, mac_app_connectors: bool) -> bool {
        self.mac_app.is_none() || mac_app_connectors
    }

    /// The transport main connects with (`McpPreset.transport`).
    pub fn transport(&self) -> &'static str {
        if self.mac_app.is_some() { "stdio" } else { "http" }
    }
}

#[allow(clippy::too_many_arguments)]
fn http(
    id: &str,
    name: &str,
    tagline: &str,
    vendor: &str,
    category: &str,
    docs_url: &str,
    url: &str,
    auth: McpPresetAuth,
) -> ConnectorCatalogEntry {
    ConnectorCatalogEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        tagline: tagline.to_owned(),
        vendor: vendor.to_owned(),
        category: category.to_owned(),
        docs_url: docs_url.to_owned(),
        availability: None,
        url: Some(url.to_owned()),
        auth,
        local: false,
        self_hosted: None,
        mac_app: None,
    }
}

/// `CONNECTOR_CATALOG`.
pub fn connector_catalog() -> Vec<ConnectorCatalogEntry> {
    let oauth = || McpPresetAuth::OAuth;
    let mut entries = vec![
        http(
            "composio",
            "Composio",
            "One API key connects Gmail, Google Calendar, Slack and hundreds more apps.",
            "By Composio",
            "Productivity",
            "https://docs.composio.dev/docs/composio-connect",
            "https://connect.composio.dev/mcp",
            McpPresetAuth::ApiKey {
                header_name: "x-consumer-api-key".to_owned(),
                key_label: "Composio API key".to_owned(),
                key_help_url: "https://dashboard.composio.dev".to_owned(),
                header_value_prefix: None,
            },
        ),
        http(
            "linear",
            "Linear",
            "Plan and build products: issues, projects and initiatives.",
            "By Linear",
            "Productivity",
            "https://linear.app/docs/mcp",
            "https://mcp.linear.app/mcp",
            oauth(),
        ),
        http(
            "atlassian-rovo",
            "Atlassian Rovo",
            "Work with Jira and Confluence from the conversation.",
            "By Atlassian",
            "Productivity",
            "https://support.atlassian.com/atlassian-ai-gateway/docs/get-started-with-the-atlassian-remote-mcp-server/",
            "https://mcp.atlassian.com/v1/mcp/authv2",
            oauth(),
        ),
        http(
            "canva",
            "Canva",
            "Create, refine and review Canva designs.",
            "By Canva",
            "Creativity",
            "https://www.canva.com/help/mcp-agent-setup/",
            "https://mcp.canva.com/mcp",
            oauth(),
        ),
    ];
    let mut figma = http(
        "figma",
        "Figma",
        "Inspect designs, extract specs and implement from Figma's hosted server.",
        "By Figma",
        "Creativity",
        "https://developers.figma.com/docs/figma-mcp-server/remote-server-installation/",
        "https://mcp.figma.com/mcp",
        oauth(),
    );
    figma.availability = Some(ConnectorUnavailable {
        reason: "Figma only lets approved apps connect to its hosted server, and Aiden isn’t approved yet. Use Figma Desktop instead."
            .to_owned(),
        alternative_id: Some("figma-desktop".to_owned()),
    });
    entries.push(figma);
    let mut figma_desktop = http(
        "figma-desktop",
        "Figma Desktop",
        "Use the designs open in the Figma desktop app. Needs Dev Mode’s desktop MCP server and a Dev or Full seat.",
        "By Figma",
        "Creativity",
        "https://developers.figma.com/docs/figma-mcp-server/local-server-installation/",
        "http://127.0.0.1:3845/mcp",
        McpPresetAuth::None,
    );
    figma_desktop.local = true;
    entries.push(figma_desktop);
    entries.push(ConnectorCatalogEntry {
        id: "imcp".to_owned(),
        name: "iMCP".to_owned(),
        tagline: "Calendar, Contacts, Messages, Reminders and more from this Mac, through the free iMCP app."
            .to_owned(),
        vendor: "By Mattt".to_owned(),
        category: "Productivity".to_owned(),
        docs_url: "https://github.com/mattt/iMCP#readme".to_owned(),
        availability: None,
        url: None,
        auth: McpPresetAuth::None,
        local: false,
        self_hosted: None,
        mac_app: Some(ConnectorMacApp {
            bundle_name: "iMCP.app".to_owned(),
            bundle_id: "co.dododo.iMCP".to_owned(),
            process_name: "iMCP".to_owned(),
            server_path: "Contents/MacOS/imcp-server".to_owned(),
            download_url: "https://imcp.app/download".to_owned(),
            minimum_macos: "15.3".to_owned(),
            choose_access: format!(
                "In iMCP’s menu bar menu, turn on only the services you want Aiden to use, such as Calendar or Reminders. The first time Aiden connects, iMCP asks whether to allow “{AIDEN_MCP_CLIENT_NAME}”: choose Allow."
            ),
            troubleshooting: format!(
                "In iMCP, check that Enable MCP Server is on and that you allowed “{AIDEN_MCP_CLIENT_NAME}”. In System Settings → Privacy & Security → Local Network, turn on imcp-server."
            ),
        }),
    });
    entries.extend([
        http(
            "stripe",
            "Stripe",
            "Create products, prices and payment links, and run Stripe operations.",
            "By Stripe",
            "Finance",
            "https://docs.stripe.com/mcp",
            "https://mcp.stripe.com",
            oauth(),
        ),
        http(
            "vercel",
            "Vercel",
            "Build, preview and deploy Vercel projects.",
            "By Vercel",
            "Developer Tools",
            "https://vercel.com/docs/agent-resources/vercel-mcp",
            "https://mcp.vercel.com",
            oauth(),
        ),
        http(
            "github",
            "GitHub",
            "Inspect repositories, triage pull requests and issues, and debug CI.",
            "By GitHub",
            "Developer Tools",
            "https://docs.github.com/en/copilot/how-tos/copilot-in-your-ide/customize-copilot/extend-copilot-with-tools-and-context/set-up-the-github-mcp-server",
            "https://api.githubcopilot.com/mcp/",
            McpPresetAuth::ApiKey {
                header_name: "Authorization".to_owned(),
                key_label: "GitHub personal access token".to_owned(),
                key_help_url: "https://github.com/settings/personal-access-tokens".to_owned(),
                header_value_prefix: Some("Bearer ".to_owned()),
            },
        ),
        http(
            "notion",
            "Notion",
            "Search, read and update pages and databases in your workspace.",
            "By Notion",
            "Productivity",
            "https://developers.notion.com/guides/mcp/get-started-with-mcp",
            "https://mcp.notion.com/mcp",
            oauth(),
        ),
        http(
            "cloudflare",
            "Cloudflare",
            "Workers, Wrangler and the Cloudflare API.",
            "By Cloudflare",
            "Developer Tools",
            "https://developers.cloudflare.com/agents/model-context-protocol/cloudflare/servers-for-cloudflare/",
            "https://mcp.cloudflare.com/mcp",
            oauth(),
        ),
        http(
            "sentry",
            "Sentry",
            "Inspect recent issues, events and performance in Sentry.",
            "By Sentry",
            "Developer Tools",
            "https://mcp.sentry.dev/",
            "https://mcp.sentry.dev/mcp",
            oauth(),
        ),
        http(
            "granola",
            "Granola",
            "Bring meeting history and notes into the conversation.",
            "By Granola",
            "Productivity",
            "https://docs.granola.ai/help-center/sharing/integrations/mcp",
            "https://mcp.granola.ai/mcp",
            oauth(),
        ),
        http(
            "monday-com",
            "monday.com",
            "Search boards and create or update items, columns and assignments.",
            "By monday.com",
            "Productivity",
            "https://developer.monday.com/api-reference/docs/integrate-with-monday-mcp",
            "https://mcp.monday.com/mcp",
            oauth(),
        ),
        http(
            "supabase",
            "Supabase",
            "Manage projects, SQL, schemas and edge functions.",
            "By Supabase",
            "Developer Tools",
            "https://supabase.com/docs/guides/ai-tools/mcp",
            "https://mcp.supabase.com/mcp",
            oauth(),
        ),
        http(
            "datadog",
            "Datadog (Preview)",
            "Analyze and act on Datadog telemetry (US1 preview).",
            "By Datadog",
            "Developer Tools",
            "https://docs.datadoghq.com/mcp_server/",
            "https://mcp.datadoghq.com/v1/mcp",
            oauth(),
        ),
        http(
            "airtable",
            "Airtable",
            "Ask questions and create or update records in Airtable.",
            "By Airtable",
            "Productivity",
            "https://support.airtable.com/articles/9897799762-using-the-airtable-mcp-server",
            "https://mcp.airtable.com/mcp",
            oauth(),
        ),
        http(
            "posthog",
            "PostHog",
            "Product analytics, flags, experiments, errors and LLM analytics.",
            "By PostHog",
            "Data & Analytics",
            "https://posthog.com/docs/model-context-protocol",
            "https://mcp.posthog.com/mcp",
            oauth(),
        ),
        {
            let mut umami = http(
                "umami",
                "Umami Analytics",
                "Website traffic, events, funnels and retention from Umami Cloud or your own server.",
                "By Umami",
                "Data & Analytics",
                "https://docs.umami.is/docs/mcp",
                "https://cloud.umami.is/mcp",
                McpPresetAuth::ApiKey {
                    header_name: "Authorization".to_owned(),
                    key_label: "Umami Cloud API key".to_owned(),
                    key_help_url: "https://cloud.umami.is/settings/api-keys".to_owned(),
                    header_value_prefix: Some("Bearer ".to_owned()),
                },
            );
            umami.self_hosted = Some(ConnectorSelfHostedOption {
                cloud_label: "Umami Cloud".to_owned(),
                cloud_description: "Hosted at cloud.umami.is/mcp. Uses a Cloud API key (Pro, Business or Enterprise)."
                    .to_owned(),
                self_hosted_label: "Self-hosted".to_owned(),
                self_hosted_description:
                    "Your own Umami v3.4.0+ server with MCP_ENABLED=1 and a self-hosted API key.".to_owned(),
                url_placeholder: "https://analytics.example.com/mcp".to_owned(),
                url_description:
                    "Your Umami instance’s /mcp endpoint (HTTPS, or HTTP on localhost). Include any base path, e.g. /umami/mcp."
                        .to_owned(),
                default_path: Some("/mcp".to_owned()),
                cloud_key_label: Some("Umami Cloud API key".to_owned()),
                cloud_key_placeholder: Some("api_…".to_owned()),
                self_hosted_key_label: Some("Umami API key".to_owned()),
                self_hosted_key_placeholder: Some("umami_…".to_owned()),
                cloud_docs_url: Some("https://docs.umami.is/docs/cloud/mcp".to_owned()),
                self_hosted_docs_url: Some("https://docs.umami.is/docs/mcp".to_owned()),
                self_hosted_key_help_url: Some("https://docs.umami.is/docs/mcp#step-2-create-an-api-key".to_owned()),
                self_hosted_key_help_label: Some("How to create a self-hosted API key".to_owned()),
            });
            umami
        },
        http(
            "dropbox",
            "Dropbox",
            "Find files, save generated content and create sharing links.",
            "By Dropbox",
            "Productivity",
            "https://help.dropbox.com/integrations/connect-dropbox-mcp-server",
            "https://mcp.dropbox.com/mcp",
            oauth(),
        ),
        http(
            "clickup",
            "ClickUp",
            "Manage ClickUp tasks, docs and spaces.",
            "By ClickUp",
            "Productivity",
            "https://developer.clickup.com/docs/connect-an-ai-assistant-to-clickups-mcp-server",
            "https://mcp.clickup.com/mcp",
            oauth(),
        ),
        http(
            "consensus",
            "Consensus",
            "Search and synthesize 220M+ peer-reviewed papers.",
            "By Consensus",
            "Education & Research",
            "https://consensus.app/home/mcp/",
            "https://mcp.consensus.app/mcp",
            oauth(),
        ),
        http(
            "higgsfield",
            "Higgsfield",
            "Generate images and videos from text or a photo. Uses your plan’s credits.",
            "By Higgsfield",
            "Creativity",
            "https://higgsfield.ai/creator-hub/help-center/integrations/what-is-higgsfield-mcp",
            "https://mcp.higgsfield.ai/mcp",
            oauth(),
        ),
    ]);
    entries
}

/// `getConnectorCatalogEntry`.
pub fn get_connector_catalog_entry(id: &str) -> Option<ConnectorCatalogEntry> {
    connector_catalog().into_iter().find(|entry| entry.id == id)
}

const COMPOSIO_SEARCH_ALIASES: &[&str] = &[
    "Gmail",
    "Google Calendar",
    "Outlook Email",
    "Outlook Calendar",
    "Slack",
    "Teams",
    "Google Drive",
    "Google Docs",
    "Google Sheets",
    "Microsoft Teams",
    "Outlook",
    "OneDrive",
    "SharePoint",
    "Zoom",
    "Shopify",
    "HubSpot",
    "Salesforce",
    "Asana",
    "Trello",
    "Discord",
];

const IMCP_SEARCH_ALIASES: &[&str] = &[
    "Calendar",
    "Apple Calendar",
    "Contacts",
    "Messages",
    "iMessage",
    "Reminders",
    "Apple Notes",
    "Apple Mail",
    "Apple Maps",
    "Apple Music",
    "Shortcuts",
    "Voice Memos",
    "Weather",
];

/// `aliasHint`: the line shown on a connector card when the search matched one of its aliases.
pub fn alias_hint(entry_id: &str) -> Option<&'static str> {
    match entry_id {
        "composio" => Some("Gmail, Slack and 500+ apps through Composio"),
        "imcp" => Some("Calendar, Messages and more from this Mac through iMCP"),
        _ => None,
    }
}

/// `searchAliases`: apps or products this connector reaches, matched by search.
pub fn search_aliases(entry_id: &str) -> &'static [&'static str] {
    match entry_id {
        "composio" => COMPOSIO_SEARCH_ALIASES,
        "atlassian-rovo" => &["Jira", "Confluence"],
        "imcp" => IMCP_SEARCH_ALIASES,
        "umami" => &["Umami Cloud", "Web Analytics", "Website Analytics"],
        _ => &[],
    }
}

/// Whether `url` points at a self-hosted endpoint rather than the catalog's hosted Cloud origin
/// (`isSelfHostedConnectorUrl`).
pub fn is_self_hosted_connector_url(entry: &ConnectorCatalogEntry, raw_url: Option<&str>) -> bool {
    if entry.self_hosted.is_none() {
        return false;
    }
    let Some(trimmed) = raw_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(entry_url) = entry.url.as_deref() else {
        return false;
    };
    match (url::Url::parse(trimmed), url::Url::parse(entry_url)) {
        (Ok(parsed), Ok(expected)) => parsed.origin().ascii_serialization() != expected.origin().ascii_serialization(),
        _ => trimmed != entry_url,
    }
}

/// Normalize a user-entered self-hosted endpoint URL (`normalizeConnectorUrl`). When `default_path`
/// is set (e.g. `"/mcp"`) and the person entered a bare instance origin with no path, query,
/// fragment, or credentials, appends `default_path`.
pub fn normalize_connector_url(raw: &str, default_path: Option<&str>) -> String {
    let trimmed = raw.trim();
    let Some(default_path) = default_path.filter(|s| !s.is_empty()) else {
        return trimmed.to_owned();
    };
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return trimmed.to_owned();
    };
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return trimmed.to_owned();
    }
    let normalized_path =
        if default_path.starts_with('/') { default_path.to_owned() } else { format!("/{default_path}") };
    format!("{}{normalized_path}", parsed.origin().ascii_serialization())
}

/// One search result (`ConnectorSearchResult`).
#[derive(Debug, Clone)]
pub struct ConnectorSearchResult {
    /// The connector.
    pub entry: ConnectorCatalogEntry,
    /// The alias the search matched, if any.
    pub matched_alias: Option<&'static str>,
}

/// `filterConnectorCatalog(entries, search, category)`: filters by category (`all` for every one)
/// and a case-insensitive search over the aliases, name, tagline, vendor, category and endpoint.
pub fn filter_connector_catalog(
    entries: &[ConnectorCatalogEntry],
    search: &str,
    category: &str,
) -> Vec<ConnectorSearchResult> {
    let needle = search.trim().to_lowercase();
    let in_category = entries.iter().filter(|entry| category == "all" || entry.category == category);
    in_category
        .filter_map(|entry| {
            let result = |matched_alias| Some(ConnectorSearchResult { entry: entry.clone(), matched_alias });
            if needle.is_empty() {
                return result(None);
            }
            // An app reached through this connector gets its hint even when the card also names it.
            let alias = search_aliases(&entry.id).iter().find(|alias| alias.to_lowercase().contains(&needle));
            if let Some(alias) = alias {
                return result(Some(*alias));
            }
            let place = entry.mac_app.as_ref().map(|app| app.bundle_name.as_str()).or(entry.url.as_deref());
            let card = [entry.name.as_str(), &entry.tagline, &entry.vendor, &entry.category, place.unwrap_or_default()]
                .join(" ")
                .to_lowercase();
            if card.contains(&needle) { result(None) } else { None }
        })
        .collect()
}
