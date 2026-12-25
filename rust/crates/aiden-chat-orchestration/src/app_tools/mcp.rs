//! `aiden_manage_mcp` (`mcp-manage-tool.ts`): list, test and turn off MCP servers; propose the rest.

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_app_proposals::{
    DetailRow, ProposalKind, ScopeInput, SecretField, canonical_json, compute_proposal_digest,
    inspect_url_for_credentials, is_wire_safe_secret_key, looks_like_secret_value, wire,
};
use aiden_json::{Object, Value, json};
use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_tools::seam::ToolSpec;

use super::{Call, Declaration, Outcome, ProposalTurn, Record, answer, outside_answer, schema, strings, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_manage_mcp";
/// Its `load_tools` line.
pub const SUMMARY: &str =
    "List, test, disable, or propose adding/editing/enabling/removing MCP servers with 1-click hot-reload.";

const SEALED: &str = "Stored encrypted in OS Keychain (never shown in chat).";

/// What the tool needs from the app. Server records are the stored ones, secrets as markers.
pub trait McpManagePort: Send + Sync {
    /// Every server as the model may read it: `id`, `name`, `transport`, `enabled`, `url`,
    /// `command`, `args`, `presetId`, `hasStoredHeaders`, `hasStoredEnv`, `status`, `toolCount`.
    fn list_servers(&self) -> Result<Vec<Value>, String>;
    /// One stored record.
    fn server(&self, id: &str) -> Result<Option<Value>, String>;
    /// Reconnects: `{ ok, toolCount?, error? }`.
    fn test_server(&self, id: &str) -> Result<Value, String>;
    /// Turns it off: `{ disabled, name }`.
    fn disable_server(&self, id: &str) -> Result<Value, String>;
    /// The computer a Mac app preset is checked against.
    fn preset_host(&self) -> McpPresetHost {
        McpPresetHost::current()
    }
}

/// `DANGEROUS_ENV_VARS`: names that change what a launched program runs, trusts or reaches.
const DANGEROUS_ENV: &[&str] = &[
    "PATH",
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "NODE_PATH",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "BASH_ENV",
    "ENV",
    "IFS",
    "SHELL",
    "ZDOTDIR",
    "CDPATH",
    "PROMPT_COMMAND",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "FTP_PROXY",
    "SOCKS_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "GIT_SSL_CAINFO",
    "GIT_SSH_COMMAND",
    "GIT_EXEC_PATH",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "HOME",
    "USERPROFILE",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "TMPDIR",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONHOME",
    "PYTHONUSERBASE",
    "RUBYOPT",
    "RUBYLIB",
    "PERL5OPT",
    "PERL5LIB",
    "PERLLIB",
    "GOPATH",
    "GOBIN",
    "GOMODCACHE",
    "GOCACHE",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "CLASSPATH",
    "DENO_DIR",
    "BUN_INSTALL",
];

const DANGEROUS_ENV_PREFIXES: &[&str] =
    &["NPM_CONFIG_", "PIP_", "UV_", "YARN_", "PNPM_", "CONDA_", "VIRTUAL_ENV", "DYLD_", "LD_", "GIT_CONFIG_"];

/// `isDangerousMcpEnvVar`. Checked when the card is made and again when it is applied.
pub fn is_dangerous_mcp_env_var(raw: &str) -> bool {
    let upper = raw.trim().to_uppercase();
    DANGEROUS_ENV.contains(&upper.as_str()) || DANGEROUS_ENV_PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
}

/// `SECRET_FIELD_NAME_PATTERN`.
fn names_a_secret(name: &str) -> bool {
    let lower = name.to_lowercase();
    ["key", "token", "secret", "password", "passwd", "auth", "bearer", "credential", "cookie"]
        .iter()
        .any(|word| lower.contains(word))
}

fn pairs(record: &Object) -> impl Iterator<Item = (&String, &str)> {
    record.iter().map(|(key, value)| (key, value.as_str().unwrap_or_default()))
}

/// `validateNonSecretRecord`: header or environment pairs a model may write in the open.
fn plain_record(kind: &str, record: &Object) -> Result<Object, String> {
    let mut clean = Object::new();
    for (raw, value) in pairs(record) {
        let key = raw.trim();
        if key.is_empty() {
            continue;
        }
        if kind == "env" && is_dangerous_mcp_env_var(key) {
            return Err(format!(
                "Environment variable \"{key}\" is blocked for security reasons. Remove it from the proposal."
            ));
        }
        if looks_like_secret_value(value) || names_a_secret(key) {
            let list = if kind == "header" { "secretHeaderNames" } else { "secretEnvNames" };
            return Err(format!(
                "Do not pass secret {kind} \"{key}\" in plain arguments. Pass \"{key}\" in {list} so the user can enter it in a masked field."
            ));
        }
        clean.insert(key, value.into());
    }
    Ok(clean)
}

/// The leading run of `[\w.-]` (or `[\w-]`) before `mark`.
fn name_before(arg: &str, mark: char, dots: bool) -> Option<&str> {
    let (name, _) = arg.split_once(mark)?;
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || (dots && c == '.');
    (!name.is_empty() && name.chars().all(word)).then_some(name)
}

fn is_address(arg: &str) -> bool {
    arg.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    })
}

/// `maskLaunchArgs`: hides anything that looks like a credential in arguments the model reads.
pub fn mask_launch_args(args: &[String]) -> Vec<String> {
    let mask = |index: usize, arg: &String| {
        let previous = index.checked_sub(1).and_then(|at| args.get(at));
        let follows_secret_flag = previous.is_some_and(|flag| {
            flag.starts_with('-') && !flag.contains('=') && !arg.starts_with('-') && names_a_secret(flag)
        });
        if follows_secret_flag {
            return "[redacted]".to_owned();
        }
        if let Some(name) = name_before(arg, '=', true).filter(|name| names_a_secret(name)) {
            return format!("{name}=[redacted]");
        }
        if is_address(arg) {
            return inspect_url_for_credentials(arg).masked_url;
        }
        // `--header "Authorization: Bearer …"` carries the name inside the value.
        if let Some(name) = name_before(arg, ':', false).filter(|name| names_a_secret(name)) {
            return format!("{name}: [redacted]");
        }
        if looks_like_secret_value(arg) { "[redacted]".to_owned() } else { arg.clone() }
    };
    args.iter().enumerate().map(|(index, arg)| mask(index, arg)).collect()
}

fn text<'a>(record: &'a Value, name: &str) -> Option<&'a str> {
    record.get(name).and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn record_of(value: Option<&Value>) -> Object {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn args_of(record: &Value) -> Vec<String> {
    let items = record.get("args").and_then(Value::as_array);
    items.map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// `sameMcpDestination`: whether stored secrets would still go to the same program or address.
pub fn same_mcp_destination(existing: &Value, next: &Value) -> bool {
    let environment = |record: &Value| canonical_json(&Value::Object(record_of(record.get("env"))));
    if text(existing, "transport") != text(next, "transport") || environment(existing) != environment(next) {
        return false;
    }
    if text(existing, "transport") == Some("http") {
        return text(existing, "url") == text(next, "url");
    }
    text(existing, "command") == text(next, "command") && args_of(existing) == args_of(next)
}

/// The command line as the card shows it.
fn command_line(server: &Value) -> Option<String> {
    let command = text(server, "command")?;
    Some(std::iter::once(command.to_owned()).chain(args_of(server)).collect::<Vec<_>>().join(" "))
}

fn slug_id(turn: &ProposalTurn, name: &str) -> String {
    let slug = super::slug(name, 48);
    let id = turn.uuid();
    if slug.is_empty() { format!("mcp-{}", &id[..8]) } else { format!("mcp-{slug}-{}", &id[..6]) }
}

/// A card never approves the command of a local server. Main's card says it does, and then the server
/// can't start.
const LAUNCH_IN_SETTINGS: &str = "It starts only once its command is approved in Settings.";

struct Tool {
    turn: Arc<ProposalTurn>,
    port: Arc<dyn McpManagePort>,
}

/// Where a new or changed server comes from.
#[derive(Default)]
struct Draft {
    server: Object,
    secret_fields: Vec<SecretField>,
    preset_key: Option<&'static str>,
    oauth: bool,
    same_destination: bool,
    warnings: Vec<String>,
}

impl Tool {
    fn masked_servers(&self) -> Result<Vec<Value>, String> {
        let mut servers = self.port.list_servers()?;
        for server in &mut servers {
            let url = text(server, "url").map(|url| inspect_url_for_credentials(url).masked_url);
            let args = server.get("args").is_some().then(|| mask_launch_args(&args_of(server)));
            if let Some(object) = server.as_object_mut() {
                if let Some(url) = url {
                    object.insert("url", url.into());
                }
                if let Some(args) = args {
                    object.insert("args", strings(args));
                }
            }
        }
        Ok(servers)
    }

    fn existing(&self, id: &str) -> Result<Value, String> {
        self.port.server(id)?.ok_or_else(|| format!("MCP server \"{id}\" was not found."))
    }

    fn run(&self, call: &Call<'_>) -> Outcome {
        let id = |purpose: &str| call.need("serverId", &format!("Provide serverId to {purpose} an MCP server."));
        match call.text("action") {
            Some("list") => Ok(answer(&json!({ "servers": self.masked_servers()? }))),
            Some("inspect") => {
                let id = id("inspect")?;
                let servers = self.masked_servers()?;
                let found = servers.iter().find(|server| text(server, "id") == Some(id));
                let found = found.ok_or_else(|| format!("MCP server \"{id}\" was not found."))?;
                Ok(answer(&json!({ "server": found })))
            }
            Some("test") => Ok(outside_answer(&self.port.test_server(id("test/reconnect")?)?)),
            Some("disable") => Ok(answer(&self.port.disable_server(id("disable")?)?)),
            Some("propose_enable") => self.propose_enable(id("enable")?),
            Some("propose_remove") => self.propose_remove(id("remove")?),
            Some("propose_add") => self.propose_save(call, false),
            Some("propose_edit") => self.propose_save(call, true),
            _ => Err("Unsupported aiden_manage_mcp action.".to_owned()),
        }
    }

    fn propose_enable(&self, id: &str) -> Outcome {
        self.turn.can_present()?;
        let existing = self.existing(id)?;
        let (name, transport) = (text(&existing, "name").unwrap_or(id), text(&existing, "transport"));
        let url = text(&existing, "url");
        let inspected = url.map(inspect_url_for_credentials);
        let environment = record_of(existing.get("env"));
        let mut env_keys: Vec<&String> = environment.keys().collect();
        env_keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        let digest = |name: &str| {
            compute_proposal_digest(ProposalKind::McpEnable, &Value::Object(record_of(existing.get(name))))
        };
        let payload = Record::default()
            .with("serverId", id)
            .maybe("expectedTransport", transport)
            .maybe("expectedUrl", url)
            .maybe("expectedCommand", text(&existing, "command"))
            .maybe("expectedArgs", existing.get("args").cloned())
            .maybe("expectedEnvKeys", (!env_keys.is_empty()).then(|| strings(&env_keys)))
            .with("expectedEnvDigest", digest("env"))
            .with("expectedHeadersDigest", digest("headers"))
            .build();
        let summary = if transport == Some("http") {
            format!("Enable and connect MCP server \"{name}\" immediately.")
        } else {
            format!("Turn on MCP server \"{name}\". {LAUNCH_IN_SETTINGS}")
        };
        let mut card = self.turn.draft(ProposalKind::McpEnable, format!("Enable {name}"), summary, payload);
        card.details =
            vec![DetailRow::mono("Server ID", id), DetailRow::new("Transport", transport.unwrap_or("stdio"))];
        card.details.extend(inspected.as_ref().map(|found| DetailRow::mono("URL", &found.masked_url)));
        card.details.extend(command_line(&existing).map(|line| DetailRow::mono("Command", line)));
        if !env_keys.is_empty() {
            let keys: Vec<&str> = env_keys.iter().map(|key| key.as_str()).collect();
            card.details.push(DetailRow::mono("Env keys", keys.join(", ")));
        }
        card.warnings = inspected.map(|found| found.warnings).unwrap_or_default();
        card.approve_label = Some(if transport == Some("http") { "Enable & Connect" } else { "Enable" }.to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id, "serverId": id })))
    }

    fn propose_remove(&self, id: &str) -> Outcome {
        self.turn.can_present()?;
        let existing = self.existing(id)?;
        let name = text(&existing, "name").unwrap_or(id);
        let mut card = self.turn.draft(
            ProposalKind::McpRemove,
            format!("Remove {name}"),
            format!("Disconnect and remove MCP server \"{name}\" and its stored credentials."),
            json!({ "serverId": id }),
        );
        card.details = vec![
            DetailRow::mono("Server ID", id),
            DetailRow::new("Transport", text(&existing, "transport").unwrap_or("stdio")),
        ];
        card.approve_label = Some("Remove MCP".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id, "serverId": id })))
    }

    /// The record of a built-in connector.
    fn preset_draft(&self, call: &Call<'_>, preset_id: &str) -> Result<Draft, String> {
        let preset = get_mcp_preset(preset_id).ok_or_else(|| format!("Unknown MCP preset \"{preset_id}\"."))?;
        let http = preset.transport() == "http";
        let location = if http { call.text("url") } else { call.text("command") };
        if http && location.is_some_and(|url| inspect_url_for_credentials(url).has_credentials()) {
            return Err("URL must not contain embedded credentials or secret query parameters. Use the masked secret input instead.".to_owned());
        }
        let server = server_from_preset(&preset, location, &self.port.preset_host())?.to_value();
        let id = text(&server, "id").unwrap_or_default();
        if let Some(existing) = self.port.server(id)? {
            return Err(format!(
                "MCP server \"{}\" ({id}) is already configured. Use action \"propose_edit\" to update it.",
                text(&existing, "name").unwrap_or(id)
            ));
        }
        let mut draft = Draft { oauth: call.flag("requiresOAuth") == Some(true), ..Draft::default() };
        match preset.auth {
            McpPresetAuth::ApiKey { .. } => {
                draft.preset_key = Some("presetApiKey");
                draft.secret_fields.push(SecretField {
                    description: Some(SEALED.to_owned()),
                    ..SecretField::required("presetApiKey", &format!("{} API Key", preset.name))
                });
            }
            McpPresetAuth::OAuth => draft.oauth = true,
            McpPresetAuth::None => {}
        }
        draft.server = record_of(Some(&server));
        Ok(draft)
    }

    /// A server written by hand, or a change to one.
    fn by_hand(
        &self,
        call: &Call<'_>,
        existing: Option<&Value>,
        headers: Option<&Object>,
        environment: Option<&Object>,
    ) -> Result<Draft, String> {
        let saved = |name: &str| existing.and_then(|server| text(server, name));
        let transport = call
            .text("transport")
            .or_else(|| saved("transport"))
            .unwrap_or(if call.text("url").is_some() { "http" } else { "stdio" });
        let http = transport == "http";
        let name = call.text("name").or_else(|| saved("name")).ok_or("Provide a name for the MCP server.")?;
        let url = if http { call.text("url").or_else(|| saved("url")) } else { None };
        let command = if http { None } else { call.text("command").or_else(|| saved("command")) };
        if http && url.is_none() {
            return Err("HTTP MCP servers require a url.".to_owned());
        }
        if !http && command.is_none() {
            return Err("Local stdio MCP servers require a command.".to_owned());
        }
        if let Some(found) = url.map(inspect_url_for_credentials).filter(|found| found.has_credentials()) {
            return Err(format!(
                "URL must not contain embedded credentials or secret query parameters ({}). Declare secretHeaderNames instead.",
                found.warnings.join(" ")
            ));
        }
        let mut oauth = call.flag("requiresOAuth") == Some(true);
        let keeps_oauth = existing.and_then(|server| server.get("oauth")).and_then(Value::as_bool) == Some(true);
        let id = saved("id").or_else(|| call.text("serverId")).map_or_else(|| slug_id(&self.turn, name), str::to_owned);
        let mut server = Record::default()
            .with("id", id)
            .with("name", name)
            .with("transport", transport)
            .with("enabled", existing.and_then(|s| s.get("enabled")).and_then(Value::as_bool).unwrap_or(true))
            .maybe("description", saved("description"))
            .maybe("presetId", saved("presetId"))
            .maybe("exposure", saved("exposure"))
            .maybe("hiddenTools", existing.and_then(|server| server.get("hiddenTools")).cloned())
            .maybe(
                "allowedWorkspaceIds",
                existing
                    .and_then(|server| server.get("allowedWorkspaceIds"))
                    .filter(|ids| ids.as_array().is_some_and(|ids| !ids.is_empty()))
                    .cloned(),
            )
            .maybe("url", url)
            .maybe("oauth", (http && (oauth || keeps_oauth)).then_some(true));
        if let Some(command) = command {
            let args = call.list("args").or_else(|| existing.map(args_of)).unwrap_or_default();
            server = server.with("command", command).with("args", strings(args));
        }
        let mut server = record_of(Some(&server.build()));
        oauth |= server.contains_key("oauth");

        // Stored secrets follow the server only while it is the same program or address with the
        // same environment; otherwise they are left behind and the card says so.
        let old_env = existing.map(|server| record_of(server.get("env"))).unwrap_or_default();
        let mut next_env = old_env.clone();
        for (key, value) in environment.into_iter().flatten() {
            next_env.insert(key.as_str(), value.clone());
        }
        let env_changes = call.list("secretEnvNames").is_some_and(|names| !names.is_empty())
            || canonical_json(&Value::Object(old_env.clone())) != canonical_json(&Value::Object(next_env));
        let same_destination = !env_changes
            && existing.is_some_and(|existing| {
                let mut candidate = server.clone();
                candidate.insert("env", Value::Object(old_env.clone()));
                same_mcp_destination(existing, &Value::Object(candidate))
            });
        let mut warnings = Vec::new();
        let mut kept_headers = Object::new();
        match existing {
            Some(existing) if same_destination => {
                kept_headers = record_of(existing.get("headers"));
                if existing.get("env").is_some() {
                    server.insert("env", Value::Object(old_env));
                }
            }
            _ => {
                if existing.is_some_and(|server| server.get("headers").is_some() || server.get("env").is_some()) {
                    warnings.push("Destination or environment changed: previously stored secret headers/env will NOT be migrated automatically. Re-enter any required secrets below.".to_owned());
                }
                if let Some(environment) = environment.filter(|environment| !environment.is_empty()) {
                    server.insert("env", Value::Object(environment.clone()));
                }
            }
        }
        for (key, value) in headers.into_iter().flatten() {
            kept_headers.insert(key.as_str(), value.clone());
        }
        if !kept_headers.is_empty() {
            server.insert("headers", Value::Object(kept_headers));
        }
        Ok(Draft { server, oauth, same_destination, warnings, ..Draft::default() })
    }

    /// Adds one masked field per secret header or variable; answers name → field key.
    fn secret_names(call: &Call<'_>, draft: &mut Draft, header: bool) -> Result<BTreeMap<String, String>, String> {
        let mut keys = BTreeMap::new();
        let names = call.list(if header { "secretHeaderNames" } else { "secretEnvNames" }).unwrap_or_default();
        for name in names.iter().map(|name| name.trim()) {
            if !header && is_dangerous_mcp_env_var(name) {
                return Err(format!("Environment variable \"{name}\" is blocked for security reasons."));
            }
            let (key, what, limit) = if header {
                (format!("header:{name}"), "header name", 57)
            } else {
                (format!("env:{name}"), "environment variable", 60)
            };
            if name.is_empty() || !is_wire_safe_secret_key(&key) {
                return Err(format!(
                    "Secret {what} \"{name}\" contains unsupported characters or exceeds the {limit}-character wire limit."
                ));
            }
            if keys.insert(name.to_owned(), key.clone()).is_some() {
                continue;
            }
            let description = if header { SEALED } else { "Environment variable stored encrypted in OS Keychain." };
            draft.secret_fields.push(SecretField {
                description: Some(description.to_owned()),
                required: Some(!draft.same_destination),
                ..SecretField::optional(&key, name)
            });
        }
        Ok(keys)
    }

    fn propose_save(&self, call: &Call<'_>, edit: bool) -> Outcome {
        self.turn.can_present()?;
        let asked = call.text("serverId");
        let existing = if edit { Some(self.existing(asked.unwrap_or_default())?) } else { None };
        if let Some(id) = asked.filter(|_| !edit) {
            if id.starts_with("preset-") {
                return Err("Use presetId instead of a manual \"preset-\" serverId when adding a built-in connector."
                    .to_owned());
            }
            if self.port.server(id)?.is_some() {
                return Err(format!("MCP server \"{id}\" already exists. Use action \"propose_edit\" to update it."));
            }
        }
        let plain = |kind: &str, name: &str| {
            call.args.get(name).and_then(Value::as_object).map(|record| plain_record(kind, record)).transpose()
        };
        let (headers, environment) = (plain("header", "headers")?, plain("env", "env")?);
        let mut draft = match call.text("presetId").filter(|_| !edit) {
            Some(preset) => self.preset_draft(call, preset)?,
            None => self.by_hand(call, existing.as_ref(), headers.as_ref(), environment.as_ref())?,
        };
        let header_keys = Self::secret_names(call, &mut draft, true)?;
        let env_keys = Self::secret_names(call, &mut draft, false)?;
        if draft.secret_fields.len() > wire::MAX_SECRET_FIELDS {
            return Err(format!(
                "At most {} secret fields may be requested per MCP proposal.",
                wire::MAX_SECRET_FIELDS
            ));
        }

        let server = Value::Object(draft.server);
        let (id, name) = (text(&server, "id").unwrap_or_default(), text(&server, "name").unwrap_or_default());
        let http = text(&server, "transport") == Some("http");
        let mut details = vec![
            DetailRow::new("Name", name),
            DetailRow::new("Transport", if http { "Remote HTTP" } else { "Local stdio command" }),
        ];
        details.extend(
            text(&server, "url").map(|url| DetailRow::mono("URL", inspect_url_for_credentials(url).masked_url)),
        );
        details.extend(command_line(&server).map(|line| DetailRow::mono("Command", line)));
        for (label, record, between) in [("Headers", &headers, ": "), ("Env", &environment, "=")] {
            if let Some(record) = record.as_ref().filter(|record| !record.is_empty()) {
                let list: Vec<String> = pairs(record).map(|(key, value)| format!("{key}{between}{value}")).collect();
                details.push(DetailRow::mono(label, list.join(", ")));
            }
        }
        if draft.oauth {
            details.push(DetailRow::new("Authentication", "Browser OAuth sign-in after approval"));
        }

        let key_map = |keys: BTreeMap<String, String>| {
            let fields: Object = keys.into_iter().map(|(name, key)| (name, Value::from(key))).collect();
            (!fields.is_empty()).then_some(Value::Object(fields))
        };
        let base = Record::default()
            .with("server", server.clone())
            .maybe("presetApiKeyField", draft.preset_key)
            .maybe("headerSecretKeys", key_map(header_keys))
            .maybe("envSecretKeys", key_map(env_keys))
            .maybe("requiresOAuth", draft.oauth.then_some(true))
            .maybe("sameDestinationEdit", draft.same_destination.then_some(true))
            // Approval refuses the card when the saved server no longer matches this record.
            .maybe("editOfDigest", existing.as_ref().map(|old| compute_proposal_digest(ProposalKind::McpSave, old)))
            .build();

        let title = if edit { format!("Update MCP: {name}") } else { format!("Add MCP: {name}") };
        let summary = if http {
            format!("Add \"{name}\" and connect its tools immediately without restarting.")
        } else {
            format!("Save the local command of \"{name}\". {LAUNCH_IN_SETTINGS}")
        };
        let mut card = self.turn.draft(ProposalKind::McpSave, title, summary, base.clone());
        if let Some(workspace) = self.turn.workspace_id().filter(|_| !edit) {
            let mut only = base.clone();
            if let Some(object) = only.as_object_mut() {
                object.insert("workspaceOnlyId", workspace.into());
            }
            let label =
                self.turn.workspace_name().map_or("This workspace only".to_owned(), |name| format!("Only {name}"));
            card.payload = only.clone();
            card.scope_options = vec![
                ScopeInput {
                    description: Some(
                        "Restricted strictly to this workspace (never exposed to future workspaces or Bots)."
                            .to_owned(),
                    ),
                    ..ScopeInput::new("workspace", &label, only)
                },
                ScopeInput {
                    description: Some("Available across every workspace.".to_owned()),
                    ..ScopeInput::new("global", "All workspaces", base)
                },
            ];
            card.default_scope_id = Some("workspace".to_owned());
        }
        let requires_secrets = !draft.secret_fields.is_empty();
        card.details = details;
        card.warnings = draft.warnings;
        card.secret_fields = draft.secret_fields;
        card.approve_label = Some(
            match (http, edit) {
                (false, _) => "Save",
                (true, true) => "Save & Reconnect",
                (true, false) => "Approve & Connect",
            }
            .to_owned(),
        );
        let view = self.turn.present(card)?;
        Ok(answer(&json!({
            "status": "proposal_shown",
            "proposalId": view.id,
            "serverId": id,
            "requiresSecrets": requires_secrets,
            "requiresOAuth": draft.oauth,
        })))
    }
}

/// `createAidenManageMcpTool`.
pub fn aiden_manage_mcp_tool(turn: Arc<ProposalTurn>, port: Arc<dyn McpManagePort>) -> ToolSpec {
    let state = Tool { turn, port };
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&[
                "list",
                "inspect",
                "test",
                "disable",
                "propose_add",
                "propose_edit",
                "propose_enable",
                "propose_remove",
            ]),
        )],
        &[
            ("serverId", schema::text(1, 128)),
            ("name", schema::text(1, 120)),
            ("transport", schema::one_of(&["http", "stdio"])),
            ("url", schema::text(1, 2048)),
            ("command", schema::text(1, 512)),
            ("args", schema::list(schema::short(512), 32)),
            ("headers", schema::map_of(json!({ "type": "string" }))),
            ("env", schema::map_of(json!({ "type": "string" }))),
            ("secretHeaderNames", schema::list(schema::text(1, 57), wire::MAX_SECRET_FIELDS)),
            ("secretEnvNames", schema::list(schema::text(1, 60), wire::MAX_SECRET_FIELDS)),
            ("requiresOAuth", schema::flag()),
            ("presetId", schema::text(1, 64)),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Manage MCP connections",
            description: "List, inspect, test/reconnect, disable, or propose adding/editing/enabling/removing MCP servers. Disabling runs immediately when allowed; adding, editing, enabling, or removing presents a 1-click approval card (with masked secret entry and instant live hot-reload). Never pass raw API keys, tokens, or Authorization headers in arguments — declare secretHeaderNames or secretEnvNames instead.".to_owned(),
            parameters,
            cancelled: "MCP management request was cancelled.",
        },
        move |call| state.run(call),
    )
}
