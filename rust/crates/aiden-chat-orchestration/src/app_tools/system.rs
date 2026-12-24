//! `aiden_system_proposals` (`system-proposals-tool.ts`): spending limits, shortcuts, web search
//! and updates.

use std::sync::Arc;

use aiden_app_proposals::{DetailRow, ProposalKind, SecretField, inspect_url_for_credentials};
use aiden_json::{Value, js_to_fixed, json};
use aiden_keymap::command::command;
use aiden_keymap::commands::CommandId;
use aiden_limits::spending::{SpendingLimitsSettings, parse_spending_limits_settings};
use aiden_tools::seam::ToolSpec;
use aiden_web::search::registry::{CredentialKind, ProviderDefinition, ReleaseState, web_search_provider_definition};

use super::{Call, Declaration, Outcome, ProposalTurn, Record, answer, schema, tool};
use aiden_approvals::coordinator::AbortSignal;

/// Its name.
pub const TOOL_NAME: &str = "aiden_system_proposals";
/// Its `load_tools` line.
pub const SUMMARY: &str = "Inspect or propose 1-click cards for spending limits, keyboard shortcuts, Web Search providers/keys, and app updates.";

/// Search providers that take an address.
pub const ENDPOINT_PROVIDERS: &[&str] = &["searxng", "firecrawl"];

/// What applying a shortcut change would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutPreview {
    /// The binding as it would be stored; `None` turns the command's shortcut off.
    pub binding: Option<String>,
    /// The command's title.
    pub command_title: String,
    /// Registered with the operating system.
    pub is_global: bool,
    /// Commands that would lose this binding.
    pub displaced: Vec<String>,
}

/// One search provider's current setup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchProviderState {
    /// Offered in this build.
    pub visible: bool,
    /// Can run in this build.
    pub adapter_available: bool,
    /// A key is saved.
    pub has_credential: bool,
    /// The saved address.
    pub endpoint: Option<String>,
}

/// The app's update state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateState {
    /// This build updates itself.
    pub supported: bool,
    /// `idle`, `checking`, `ready`, …
    pub status: String,
    /// The version found.
    pub version: Option<String>,
    /// The running version.
    pub current_version: String,
    /// Downloaded and verified.
    pub can_install_now: bool,
    /// Installing asks for the system password.
    pub needs_password: bool,
}

impl UpdateState {
    fn to_value(&self, status: &str, proposal_id: Option<&str>) -> Value {
        Record::default()
            .with("supported", self.supported)
            .with("status", status)
            .maybe("version", self.version.as_deref())
            .with("currentVersion", self.current_version.as_str())
            .with("canInstallNow", self.can_install_now)
            .maybe("needsPassword", self.needs_password.then_some(true))
            .maybe("proposalId", proposal_id)
            .build()
    }
}

/// What the tool needs from the app.
pub trait SystemProposalsPort: Send + Sync {
    /// `{ spendingLimits, globalShortcuts, webSearch, appUpdate }`.
    fn status(&self) -> Result<Value, String>;
    /// The limits in force.
    fn spending_limits(&self) -> Result<SpendingLimitsSettings, String>;
    /// Checks a `KeybindingMutation` without saving it.
    fn preview_shortcut(&self, mutation: &Value) -> Result<ShortcutPreview, String>;
    /// One search provider.
    fn search_provider(&self, id: &str) -> Result<SearchProviderState, String>;
    /// Search providers on the active route.
    fn active_search_providers(&self) -> Result<Vec<String>, String>;
    /// Reads the update state; `trigger` looks for a new version first.
    fn app_update(&self, trigger: bool, signal: Option<&AbortSignal>) -> Result<UpdateState, String>;
}

struct Tool {
    turn: Arc<ProposalTurn>,
    port: Arc<dyn SystemProposalsPort>,
}

fn dollars(value: Option<f64>) -> String {
    value.map_or("No limit".to_owned(), |value| format!("${}", js_to_fixed(value, 2)))
}

fn shown(id: &str) -> Value {
    json!({ "status": "proposal_shown", "proposalId": id })
}

/// `isLoopbackHost`.
fn is_loopback(host: &str) -> bool {
    matches!(host.to_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

/// A custom search address: plain http(s), nothing secret, no query.
///
/// Checked when the card is made and again when it is applied.
pub fn check_search_endpoint(provider_id: &str, raw: &str) -> Result<(String, Option<&'static str>), String> {
    if !ENDPOINT_PROVIDERS.contains(&provider_id) {
        return Err(format!("Web Search provider \"{provider_id}\" does not accept a custom endpoint."));
    }
    let endpoint = raw.trim();
    if endpoint.is_empty() || endpoint.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}') {
        return Err("Web Search endpoint contains invalid characters.".to_owned());
    }
    if inspect_url_for_credentials(endpoint).has_credentials() {
        return Err(
            "Do not embed API keys or credentials inside the endpoint URL. Use the masked API key field instead."
                .to_owned(),
        );
    }
    let url = url::Url::parse(endpoint).map_err(|_| "Web Search endpoint must be a valid http(s) URL.".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Web Search endpoint must use http:// or https://.".to_owned());
    }
    let filled = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
    if filled(url.query()) || filled(url.fragment()) {
        return Err("Web Search endpoint must not contain query parameters or fragments.".to_owned());
    }
    let open = url.scheme() == "http" && !url.host_str().is_some_and(is_loopback);
    let warning = "Plaintext http:// endpoint on a non-loopback host sends search requests unencrypted.";
    Ok((endpoint.to_owned(), open.then_some(warning)))
}

fn needs_key(kind: CredentialKind) -> bool {
    matches!(kind, CredentialKind::ApiKey | CredentialKind::EndpointAndApiKey | CredentialKind::ApiKeyAndZone)
}

/// One provider's part of a web search card.
#[derive(Default)]
struct SearchChange {
    label: Option<&'static str>,
    endpoint: Option<String>,
    custom_endpoint: bool,
    secret_fields: Vec<SecretField>,
    details: Vec<DetailRow>,
    warnings: Vec<String>,
}

impl Tool {
    fn run(&self, call: &Call<'_>) -> Outcome {
        match call.text("action") {
            Some("get_status") => {
                let status = self.port.status()?;
                call.check()?;
                Ok(answer(&status))
            }
            Some("propose_spending_limit") => self.spending(call),
            Some("propose_shortcut") => self.shortcut(call),
            Some("propose_web_search_config") => self.web_search(call),
            Some("check_app_update") => self.update(call),
            _ => Err("Unsupported aiden_system_proposals action.".to_owned()),
        }
    }

    fn spending(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        let amounts = ["chatUsd", "botMonthUsd", "routineRunUsd"];
        if !amounts.iter().chain(&["monthStartDay"]).any(|name| call.args.get(name).is_some()) {
            return Err(
                "Provide at least one spending limit field (chatUsd, botMonthUsd, routineRunUsd, or monthStartDay)."
                    .to_owned(),
            );
        }
        let mut next = self.port.spending_limits()?.to_value();
        call.check()?;
        if let Some(next) = next.as_object_mut() {
            for name in amounts {
                match call.args.get(name) {
                    Some(Value::Null) => drop(next.remove(name)),
                    Some(value) => drop(next.insert(name, value.clone())),
                    None => {}
                }
            }
            if let Some(day) = call.args.get("monthStartDay") {
                next.insert("monthStartDay", day.clone());
            }
        }
        let limits = parse_spending_limits_settings(&next).ok_or(
            "Invalid spending limits. Amounts must be between $0.01 and $100,000, and monthStartDay must be 1–28.",
        )?;
        let mut card = self.turn.draft(
            ProposalKind::SystemSpending,
            "Update Spending Limits",
            "Apply these API spending caps across chats, Bots, and routines.",
            json!({ "spendingLimits": limits.to_value() }),
        );
        card.details = vec![
            DetailRow::new("Per chat limit", dollars(limits.chat_usd)),
            DetailRow::new("Per Bot monthly limit", dollars(limits.bot_month_usd)),
            DetailRow::new("Per routine run limit", dollars(limits.routine_run_usd)),
        ];
        card.details.extend(limits.month_start_day.map(|day| DetailRow::new("Month reset day", format!("Day {day}"))));
        card.approve_label = Some("Save Limits".to_owned());
        card.remote_supported = true;
        Ok(answer(&shown(&self.turn.present(card)?.id)))
    }

    fn shortcut(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        let id = call.text("commandId").unwrap_or_default().trim();
        let Some(known) = CommandId::parse(id) else { return Err(format!("Unknown shortcut command \"{id}\".")) };
        let binding = call.text("binding").map(str::trim).filter(|binding| !binding.is_empty());
        let mutation = Record::default().with("commandId", id);
        let mutation = if call.flag("reset") == Some(true) {
            mutation.with("reset", true)
        } else if let Some(disabled) = call.flag("disabled") {
            mutation.with("disabled", disabled)
        } else if let Some(binding) = binding {
            mutation.with("binding", binding).maybe("replace", call.flag("replaceConflict").filter(|replace| *replace))
        } else {
            return Err("Provide binding, disabled, or reset: true for propose_shortcut.".to_owned());
        }
        .build();
        let preview = self.port.preview_shortcut(&mutation)?;
        call.check()?;
        let title = if preview.command_title.is_empty() { command(known).title } else { &preview.command_title };
        let summary = if preview.is_global {
            "Re-register this global OS shortcut immediately on approval."
        } else {
            "Update this keyboard shortcut immediately on approval."
        };
        let mut card = self.turn.draft(
            ProposalKind::SystemShortcut,
            format!("Update Shortcut: {title}"),
            summary,
            json!({ "mutation": mutation }),
        );
        card.details = vec![
            DetailRow::new("Command", title),
            DetailRow::mono("Command ID", id),
            match preview.binding {
                Some(binding) => DetailRow::mono("New shortcut", binding),
                None => DetailRow::new("New shortcut", "Disabled"),
            },
            DetailRow::new("Scope", if preview.is_global { "Global OS hotkey" } else { "In-app shortcut" }),
        ];
        if !preview.displaced.is_empty() {
            card.warnings = vec![format!("This will unbind conflicting command(s): {}.", preview.displaced.join(", "))];
        }
        card.approve_label = Some("Apply Shortcut".to_owned());
        Ok(answer(&shown(&self.turn.present(card)?.id)))
    }

    fn search_provider(&self, call: &Call<'_>, id: &str) -> Result<SearchChange, String> {
        let unknown = || format!("Unknown Web Search provider \"{id}\".");
        let ProviderDefinition { label, credential_kind: kind, release_state, .. } =
            web_search_provider_definition(id).ok_or_else(unknown)?;
        if release_state == ReleaseState::Blocked {
            return Err(format!("Web Search provider \"{id}\" is not available ({}).", release_state.as_str()));
        }
        let mut change = SearchChange { label: Some(label), ..SearchChange::default() };
        // The address is checked before anything is read.
        if let Some(raw) = call.text("endpoint") {
            let (endpoint, warning) = check_search_endpoint(id, raw)?;
            change.endpoint = Some(endpoint);
            change.warnings.extend(warning.map(str::to_owned));
        }
        let state = self.port.search_provider(id)?;
        call.check()?;
        if !state.visible || !state.adapter_available {
            return Err(format!("Web Search provider \"{id}\" is not available in this build."));
        }
        let current = state.endpoint.as_deref().map(str::trim).filter(|endpoint| !endpoint.is_empty());
        change.custom_endpoint =
            change.endpoint.is_some() || current.is_some() || kind == CredentialKind::EndpointAndApiKey;
        if kind == CredentialKind::EndpointAndApiKey && change.endpoint.is_none() && current.is_none() {
            return Err(format!("Web Search provider \"{label}\" requires an endpoint URL before setting an API key."));
        }
        // A saved key belongs to its address, so a new address starts without one.
        let bare = |endpoint: &str| endpoint.trim_end_matches('/').to_owned();
        let moved = change.endpoint.as_deref().is_some_and(|next| Some(bare(next)) != current.map(bare));
        let has_key = state.has_credential && !moved;
        let loses_key = state.has_credential && moved;
        if loses_key {
            change.warnings.push(
                "The saved API key only works with the current endpoint. Enter a key for the new one.".to_owned(),
            );
        }
        change.details.push(DetailRow::new("Provider", format!("{label} ({id})")));
        if call.flag("setActiveProvider") == Some(true) {
            change.details.push(DetailRow::new("Routing", format!("Fixed ({label})")));
        }
        change.details.extend(change.endpoint.as_deref().map(|endpoint| DetailRow::mono("Endpoint", endpoint)));
        let takes_key = needs_key(kind) || kind == CredentialKind::OptionalApiKey;
        let asks = call.flag("requestApiKey") == Some(true) || loses_key || (!has_key && needs_key(kind));
        if takes_key && asks {
            let placeholder = if has_key { "Leave blank to keep saved key" } else { "Paste API key" };
            change.secret_fields.push(SecretField {
                description: Some("Stored encrypted in Aiden's keychain. Never sent to the chat model.".to_owned()),
                required: Some(!has_key && kind != CredentialKind::OptionalApiKey),
                placeholder: Some(placeholder.to_owned()),
                ..SecretField::optional("apiKey", &format!("{label} API Key"))
            });
        }
        Ok(change)
    }

    /// Whether searches already go to an address someone typed.
    fn active_route_is_custom(&self, call: &Call<'_>) -> Result<bool, String> {
        for id in self.port.active_search_providers()? {
            let Some(definition) = web_search_provider_definition(&id) else { continue };
            if definition.credential_kind == CredentialKind::EndpointAndApiKey {
                return Ok(true);
            }
            if ENDPOINT_PROVIDERS.contains(&id.as_str()) {
                let state = self.port.search_provider(&id)?;
                call.check()?;
                if state.endpoint.is_some_and(|endpoint| !endpoint.trim().is_empty()) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn web_search(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        let (provider, enabled) = (call.text("providerId"), call.flag("webSearchEnabled"));
        let activate = call.flag("setActiveProvider") == Some(true);
        if call.text("endpoint").is_some() && provider.is_none() {
            return Err("Specify providerId (searxng or firecrawl) when setting an endpoint.".to_owned());
        }
        let mut change = match provider {
            Some(id) => self.search_provider(call, id)?,
            None => SearchChange::default(),
        };
        if let Some(enabled) = enabled {
            change.details.insert(0, DetailRow::new("Web Search", if enabled { "Enabled" } else { "Disabled" }));
        }
        // Turning search on without choosing a provider keeps the active route, so a custom
        // address there keeps the card on this computer too.
        if !change.custom_endpoint && (provider.is_none() || (enabled.is_some() && !activate)) {
            change.custom_endpoint = self.active_route_is_custom(call)?;
        }
        if change.details.is_empty() && change.secret_fields.is_empty() {
            return Err(
                "Provide webSearchEnabled, providerId, endpoint, or requestApiKey to propose a Web Search change."
                    .to_owned(),
            );
        }
        call.check()?;
        let title = match (change.label, enabled) {
            (Some(label), _) => format!("Configure Web Search: {label}"),
            (None, Some(false)) => "Disable Web Search".to_owned(),
            (None, _) => "Update Web Search Settings".to_owned(),
        };
        let summary = if change.secret_fields.is_empty() {
            "Apply these Web Search settings immediately."
        } else {
            "Save your API key securely to keychain and update Web Search settings."
        };
        let payload = Record::default()
            .maybe("enabled", enabled)
            .maybe("providerId", provider)
            .maybe("endpoint", change.endpoint)
            .maybe("setActiveProvider", activate.then_some(true))
            .build();
        let mut card = self.turn.draft(ProposalKind::SystemWebSearch, title, summary, payload);
        card.details = change.details;
        card.warnings = change.warnings;
        card.secret_fields = change.secret_fields;
        card.approve_label = Some("Save Web Search".to_owned());
        // A proposed or saved custom address never leaves this computer's own confirmation.
        card.remote_supported = !change.custom_endpoint;
        Ok(answer(&shown(&self.turn.present(card)?.id)))
    }

    fn update(&self, call: &Call<'_>) -> Outcome {
        let update = self.port.app_update(call.flag("triggerCheck") == Some(true), call.signal)?;
        call.check()?;
        let ready = update.version.clone().filter(|_| update.can_install_now && update.status == "ready");
        let Some(version) = ready else { return Ok(answer(&update.to_value(&update.status, None))) };
        self.turn.can_present()?;
        let mut card = self.turn.draft(
            ProposalKind::SystemUpdateRestart,
            format!("Update & Restart to {version}"),
            "A verified update is downloaded and ready to install.",
            json!({ "expectedVersion": version }),
        );
        card.details = vec![
            DetailRow::mono("Current version", &update.current_version),
            DetailRow::mono("Ready version", version.as_str()),
        ];
        card.warnings =
            vec!["Approving restarts Aiden (saving open work first) to install the downloaded update.".to_owned()];
        if update.needs_password {
            card.warnings.push("Linux will prompt for your system password to install the package.".to_owned());
        }
        card.approve_label = Some("Update & Restart".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&update.to_value("proposal_shown", Some(&view.id))))
    }
}

/// `createAidenSystemProposalsTool`.
pub fn aiden_system_proposals_tool(turn: Arc<ProposalTurn>, port: Arc<dyn SystemProposalsPort>) -> ToolSpec {
    let state = Tool { turn, port };
    let amount = json!({ "anyOf": [{ "type": "number", "minimum": 0.01, "maximum": 100_000 }, { "type": "null" }] });
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&[
                "get_status",
                "propose_spending_limit",
                "propose_shortcut",
                "propose_web_search_config",
                "check_app_update",
            ]),
        )],
        &[
            ("chatUsd", amount.clone()),
            ("botMonthUsd", amount.clone()),
            ("routineRunUsd", amount),
            ("monthStartDay", schema::integer(1, 28)),
            ("commandId", schema::text(1, 80)),
            ("binding", schema::text(1, 80)),
            ("disabled", schema::flag()),
            ("reset", schema::flag()),
            ("replaceConflict", schema::flag()),
            ("webSearchEnabled", schema::flag()),
            ("providerId", schema::text(1, 64)),
            ("endpoint", schema::text(1, 512)),
            ("setActiveProvider", schema::flag()),
            ("requestApiKey", schema::flag()),
            ("triggerCheck", schema::flag()),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "System settings & updates",
            description: "Inspect or propose 1-click approval cards for spending limits, keyboard shortcuts (live OS re-registration), Web Search providers (with masked API key entry), and checking/restarting for Aiden updates.".to_owned(),
            parameters,
            cancelled: "System action was cancelled.",
        },
        move |call| state.run(call),
    )
}
