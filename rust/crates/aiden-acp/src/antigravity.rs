//! Google Antigravity concrete release metadata & service composition root
//! (`main/services/antigravity/{release,service}.ts`).
//!
//! Manual-only downloads per AGENTS.md: nothing is fetched until the person clicks Install.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_git::executable::ExecPlatform;
use aiden_pi_ai::{Model, ModelCost};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::antigravity_auth::{
    AntigravityAuthInteraction, has_antigravity_sign_in, sign_in_with_google, sign_out_of_google,
};
use crate::environment::{ChildEnvironmentOptions, build_child_environment};
use crate::errors::{AcpHarnessError, AcpHarnessErrorCode};
use crate::harness::{
    AcpHarnessDefinition, AcpHostPermission, AcpLaunchContext, AcpLaunchPurpose, AcpLaunchSpec, AcpModelProjection,
    AcpPermissionClassification, AcpPlatformAsset, AcpPlatformKey, AcpQuestion, AcpQuestionOption, AcpRelease,
    AcpReleaseMember, host_platform_key,
};
use crate::host::AcpHostRegistry;
use crate::installer::{AcpDownloadResponse, AcpInstallerDependencies, AcpRuntimeInstaller, AcpRuntimeState};
use crate::launcher::{AcpLaunchObservers, AcpRuntimeLauncher};
use crate::pid_ledger::AcpPidLedger;
use crate::protocol::{InitializeResponse, RequestPermissionRequest, SessionConfigOption, ToolCallUpdate, ToolKind};
use crate::provider::{AcpHarnessProvider, AcpModelDiscoverer, AcpProviderSignIn};
use crate::runtime::{AcpHarnessRuntime, AcpRuntimeOptions};
use crate::session_store::AcpSessionStore;
use crate::shared::{AcpHarnessRuntimeStatus, AcpHarnessStatus};
use crate::status::project_runtime;

pub const ANTIGRAVITY_PROVIDER_ID: &str = "antigravity";
pub const ANTIGRAVITY_LABEL: &str = "Google Antigravity";
pub const ANTIGRAVITY_PUBLISHER: &str = "Google";
pub const ANTIGRAVITY_API: &str = "antigravity-acp";
pub const ANTIGRAVITY_AGENT_NAME: &str = "antigravity-acp";
pub const ANTIGRAVITY_VERSION: &str = "1.4.3";
/// Prefix the `BROWSER` hook writes before the URL Antigravity asked it to open (`definition.ts`).
pub const AUTH_URL_MARKER: &str = "__AIDEN_ANTIGRAVITY_AUTH_URL__";

/// Pinned Google Antigravity ACP release (`main/services/antigravity/release.ts`).
pub fn antigravity_release() -> AcpRelease {
    let mut platforms = BTreeMap::new();
    platforms.insert(
        AcpPlatformKey::DarwinArm64,
        AcpPlatformAsset {
            url: "https://dl.google.com/agy-extensions/releases/macos/agy-acp-server-1.4.3-darwin-arm64.zip".to_owned(),
            sha256: "c57db0a9b8b712daa9c3c17cdb990a61842ea569f279e8bd79d7aa85a303b20b".to_owned(),
            archive_bytes: 114_147_623,
            members: vec![
                AcpReleaseMember { name: "agy_acp_server.par".to_owned(), bytes: 282_446_160 },
                AcpReleaseMember { name: "localharness_external".to_owned(), bytes: 122_957_936 },
            ],
            executable: "agy_acp_server.par".to_owned(),
            args: Vec::new(),
        },
    );
    platforms.insert(
        AcpPlatformKey::DarwinX64,
        AcpPlatformAsset {
            url: "https://dl.google.com/agy-extensions/releases/macos/agy-acp-server-1.4.3-darwin-x86_64.zip"
                .to_owned(),
            sha256: "9392dbbdad7f0663dbfb5a0bf641297b0cf80d2ee9cd2d49a616bbbc7378731d".to_owned(),
            archive_bytes: 119_801_100,
            members: vec![
                AcpReleaseMember { name: "agy_acp_server.par".to_owned(), bytes: 286_653_712 },
                AcpReleaseMember { name: "localharness_external".to_owned(), bytes: 127_612_208 },
            ],
            executable: "agy_acp_server.par".to_owned(),
            args: Vec::new(),
        },
    );
    platforms.insert(
        AcpPlatformKey::LinuxX64,
        AcpPlatformAsset {
            url: "https://dl.google.com/agy-extensions/releases/linux/agy-acp-server-1.4.3-linux-x86_64.zip".to_owned(),
            sha256: "0634ce5306ba92c932945455e7a83fda78e2d99c33fa8aa6ee0566206a382714".to_owned(),
            archive_bytes: 336_846_435,
            members: vec![
                AcpReleaseMember { name: "agy_acp_server.par".to_owned(), bytes: 927_707_135 },
                AcpReleaseMember { name: "localharness_external".to_owned(), bytes: 133_926_136 },
            ],
            executable: "agy_acp_server.par".to_owned(),
            args: vec!["--uid=".to_owned()],
        },
    );
    platforms.insert(
        AcpPlatformKey::LinuxArm64,
        AcpPlatformAsset {
            url: "https://dl.google.com/agy-extensions/releases/linux/agy-acp-server-1.4.3-linux-arm64.zip".to_owned(),
            sha256: "05c153443b0b1175151c760eeddea538950bc9843e317d54786a1f03670182bc".to_owned(),
            archive_bytes: 322_887_047,
            members: vec![
                AcpReleaseMember { name: "agy_acp_server.par".to_owned(), bytes: 932_662_106 },
                AcpReleaseMember { name: "localharness_external".to_owned(), bytes: 127_512_832 },
            ],
            executable: "agy_acp_server.par".to_owned(),
            args: vec!["--uid=".to_owned()],
        },
    );
    AcpRelease { version: ANTIGRAVITY_VERSION.to_owned(), platforms }
}

/// `ANTIGRAVITY_SIGN_IN_METHOD`.
pub const ANTIGRAVITY_SIGN_IN_METHOD: &str = "oauth-personal";
/// `ANTIGRAVITY_HARNESS_MEMBER` (`release.ts`).
pub const ANTIGRAVITY_HARNESS_MEMBER: &str = "localharness_external";
const QUESTION_PREFIX: &str = "interaction_";
const SECURITY_WARNING_META: &str = "agy.security.warning";

/// Ambient Google credentials and Antigravity state the agent must never inherit (`ANTIGRAVITY_STRIPPED_ENV`).
pub const ANTIGRAVITY_STRIPPED_ENV: [&str; 19] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "ANTIGRAVITY_HARNESS_PATH",
    "GEMINI_HOME",
    "BROWSER",
    "PYTHONUNBUFFERED",
    "TMPDIR",
    "TEMP",
    "TMP",
];

const HOST_INSTRUCTIONS_PREAMBLE: &str = "You are running inside Aiden, a desktop app. Your file reads and writes go through Aiden and are limited to this chat's folder. Tools whose names start with `aiden_` are Aiden's own tools; use them for things your built-in tools cannot do. The instructions below were written for Aiden's own tool names; use your equivalent tools.";

/// Directory Antigravity keeps its own credentials and settings in, under `GEMINI_HOME` (`antigravityProfileDir`).
pub fn antigravity_profile_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("profile")
}

/// `antigravitySettingsPath`.
pub fn antigravity_settings_path(state_dir: &Path) -> PathBuf {
    antigravity_profile_dir(state_dir).join("antigravity-acp").join("settings.json")
}

/// `antigravityTokenPath`.
pub fn antigravity_token_path(state_dir: &Path) -> PathBuf {
    antigravity_profile_dir(state_dir).join("antigravity-acp").join("acp_token.json")
}

/// Chat and catalog launches need the auth type recorded in settings so the server uses the saved
/// token without an interactive `authenticate` (`ensureSignedInSettings`).
fn ensure_signed_in_settings(state_dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let file = antigravity_settings_path(state_dir);
    if let Some(parent) = file.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    }
    let mut settings = std::fs::read_to_string(&file)
        .ok()
        .and_then(|raw| aiden_json::parse(&raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let mut auth = settings.get("auth").and_then(aiden_json::Value::as_object).cloned().unwrap_or_default();
    if auth.get("type").and_then(aiden_json::Value::as_str) == Some(ANTIGRAVITY_SIGN_IN_METHOD) {
        return Ok(());
    }
    auth.insert("type", aiden_json::Value::from(ANTIGRAVITY_SIGN_IN_METHOD));
    settings.insert("auth", aiden_json::Value::Object(auth));
    let temporary = file.with_extension(format!("json.{}.tmp", std::process::id()));
    {
        use std::io::Write;
        let mut out =
            std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
        out.write_all(aiden_json::to_string_pretty(&aiden_json::Value::Object(settings)).as_bytes())?;
        out.write_all(b"\n")?;
    }
    std::fs::rename(&temporary, &file)
}

/// The Google authorization URL Antigravity printed, if this stderr line carries one (`authorizationUrlFromStderr`).
pub fn authorization_url_from_stderr(line: &str) -> Option<String> {
    let candidate = if let Some(marker) = line.find(AUTH_URL_MARKER) {
        Some(&line[marker + AUTH_URL_MARKER.len()..])
    } else {
        line.find("Open the following link to authenticate").and_then(|at| {
            let rest = &line[at..];
            let colon = rest.find(':')?;
            rest[colon + 1..].split_whitespace().next()
        })
    };
    candidate.map(str::trim).filter(|url| !url.is_empty()).map(str::to_owned)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    fn key(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

#[derive(Default, Clone)]
struct Variants {
    low: Option<String>,
    medium: Option<String>,
    high: Option<String>,
}

impl Variants {
    fn set(&mut self, effort: Effort, value: String) {
        match effort {
            Effort::Low => self.low = Some(value),
            Effort::Medium => self.medium = Some(value),
            Effort::High => self.high = Some(value),
        }
    }
    fn len(&self) -> usize {
        [&self.low, &self.medium, &self.high].iter().filter(|v| v.is_some()).count()
    }
    fn values(&self) -> Vec<&str> {
        [&self.low, &self.medium, &self.high].iter().filter_map(|v| v.as_deref()).collect()
    }
}

fn base_model(id: &str, name: &str, thinking_level_map: Option<aiden_json::Object>) -> Model {
    Model {
        id: id.to_owned(),
        name: name.to_owned(),
        api: ANTIGRAVITY_API.to_owned(),
        provider: ANTIGRAVITY_PROVIDER_ID.to_owned(),
        base_url: String::new(),
        reasoning: thinking_level_map.is_some(),
        input: vec!["text".to_owned(), "image".to_owned()],
        cost: ModelCost::default(),
        context_window: 1_000_000.0,
        max_tokens: 65_536.0,
        headers: None,
        compat: None,
        thinking_level_map,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        prompt_cache: None,
        input_limits: None,
    }
}

fn reasoning_model(id: &str, name: &str, variants: &Variants) -> Model {
    let mut map = aiden_json::Object::new();
    let tier = |v: &Option<String>| v.clone().map(aiden_json::Value::from).unwrap_or(aiden_json::Value::Null);
    map.insert("off", aiden_json::Value::Null);
    map.insert("minimal", aiden_json::Value::Null);
    map.insert("low", tier(&variants.low));
    map.insert("medium", tier(&variants.medium));
    map.insert("high", tier(&variants.high));
    map.insert("xhigh", aiden_json::Value::Null);
    map.insert("max", aiden_json::Value::Null);
    base_model(id, name, Some(map))
}

/// Shown until the first authenticated discovery replaces it (`fallbackAntigravityModels`).
pub fn fallback_antigravity_models() -> Vec<Model> {
    vec![
        reasoning_model(
            "gemini-3.8-flash",
            "Gemini 3.8 Flash",
            &Variants {
                low: Some("gemini-3.8-flash-low".to_owned()),
                medium: Some("gemini-3.8-flash-medium".to_owned()),
                high: Some("gemini-3.8-flash-high".to_owned()),
            },
        ),
        reasoning_model(
            "gemini-3.1-pro",
            "Gemini 3.1 Pro",
            &Variants {
                low: Some("gemini-3.1-pro-low".to_owned()),
                medium: None,
                high: Some("gemini-pro-agent".to_owned()),
            },
        ),
    ]
}

fn valid_id(id: &str) -> bool {
    let count = id.chars().count();
    count > 0 && count <= 128 && id.chars().all(|c| (c as u32) >= 32 && (c as u32) != 127)
}

fn title_from_id(id: &str) -> String {
    id.split('-')
        .map(|part| {
            if part == "gemini" {
                "Gemini".to_owned()
            } else {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_effort(raw: &str) -> Option<Effort> {
    match raw.to_ascii_lowercase().as_str() {
        "low" => Some(Effort::Low),
        "medium" => Some(Effort::Medium),
        "high" => Some(Effort::High),
        _ => None,
    }
}

/// `effortOf`: `Name (low)` by name, else `<id>-low` by id.
fn effort_of(value: &str, name: &str) -> Option<(String, Effort)> {
    let trimmed = name.trim();
    if let Some(open) = trimmed.rfind('(')
        && trimmed.ends_with(')')
        && let Some(effort) = parse_effort(&trimmed[open + 1..trimmed.len() - 1])
    {
        let base = trimmed[..open].trim();
        if !base.is_empty() {
            return Some((base.to_owned(), effort));
        }
    }
    let (base, suffix) = value.rsplit_once('-')?;
    if base.is_empty() {
        return None;
    }
    let effort = match suffix {
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        _ => return None,
    };
    Some((title_from_id(base), effort))
}

fn canonical_id(name: &str, variants: &Variants) -> String {
    let bases: Vec<String> = variants
        .values()
        .into_iter()
        .map(|value| {
            for suffix in ["-low", "-medium", "-high"] {
                if let Some(stripped) = value.strip_suffix(suffix) {
                    return stripped.to_owned();
                }
            }
            value.to_owned()
        })
        .collect();
    if let Some(first) = bases.first()
        && bases.iter().all(|b| b == first)
    {
        return first.clone();
    }
    let mut out = String::new();
    let mut dash = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

/// `projectNativeModels`.
pub fn project_native_models(choices: &[(String, String)]) -> Vec<Model> {
    let safe: Vec<&(String, String)> = choices.iter().filter(|(value, _)| valid_id(value.trim())).collect();
    let mut order: Vec<String> = Vec::new();
    let mut groups: BTreeMap<String, (String, Variants, Vec<String>)> = BTreeMap::new();
    for (value, name) in &safe {
        let Some((base, effort)) = effort_of(value, name) else { continue };
        let key = base.to_lowercase();
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        let group = groups.entry(key).or_insert_with(|| (base.clone(), Variants::default(), Vec::new()));
        group.1.set(effort, value.trim().to_owned());
        group.2.push(value.trim().to_owned());
    }
    let mut emitted_groups = std::collections::BTreeSet::new();
    let mut emitted = std::collections::BTreeSet::new();
    let mut output = Vec::new();
    for (value, name) in &safe {
        let id = value.trim().to_owned();
        if emitted.contains(&id) {
            continue;
        }
        let key = effort_of(value, name).map(|(base, _)| base.to_lowercase());
        if let Some(key) = key
            && let Some((group_name, variants, members)) = groups.get(&key)
            && variants.len() >= 2
        {
            if !emitted_groups.insert(key) {
                continue;
            }
            for member in members {
                emitted.insert(member.clone());
            }
            output.push(reasoning_model(&canonical_id(group_name, variants), group_name, variants));
            continue;
        }
        emitted.insert(id.clone());
        let display = if name.trim().is_empty() { id.clone() } else { name.trim().to_owned() };
        output.push(base_model(&id, &display, None));
    }
    drop(order);
    output
}

/// `modelChoicesFromConfig`.
pub fn model_choices_from_config(options: &[SessionConfigOption]) -> (Option<String>, Vec<(String, String)>) {
    let Some(option) = options.iter().find(|candidate| {
        (candidate.category.as_deref() == Some("model") || candidate.id == "model") && candidate.option_type == "select"
    }) else {
        return (None, Vec::new());
    };
    let mut choices = Vec::new();
    for entry in &option.options {
        match entry {
            crate::protocol::SessionConfigSelectEntry::Option(o) => choices.push((o.value.clone(), o.name.clone())),
            crate::protocol::SessionConfigSelectEntry::Group { options, .. } => {
                for nested in options {
                    choices.push((nested.value.clone(), nested.name.clone()));
                }
            }
        }
    }
    (Some(option.id.clone()), choices)
}

/// The exact native id for Aiden's model and thinking level; unsupported tiers clamp to the nearest
/// (`nativeAntigravityModelId`).
pub fn native_antigravity_model_id(model: &Model, reasoning: Option<&str>) -> String {
    let Some(map) = model.thinking_level_map.as_ref().filter(|_| model.reasoning) else {
        return model.id.clone();
    };
    let preferred = match reasoning {
        Some("minimal" | "low") => Effort::Low,
        Some("high" | "xhigh" | "max") => Effort::High,
        _ => Effort::Medium,
    };
    let order = match preferred {
        Effort::Low => [Effort::Low, Effort::Medium, Effort::High],
        Effort::High => [Effort::High, Effort::Medium, Effort::Low],
        Effort::Medium => [Effort::Medium, Effort::High, Effort::Low],
    };
    for effort in order {
        if let Some(value) = map.get(effort.key()).and_then(aiden_json::Value::as_str)
            && !value.is_empty()
        {
            return value.to_owned();
        }
    }
    model.id.clone()
}

/// `classifyAntigravityPermission`: fixed-choice questions arrive as permission requests on `interaction_*` calls.
pub fn classify_antigravity_permission(request: &RequestPermissionRequest) -> AcpPermissionClassification {
    if request.tool_call.tool_call_id.starts_with(QUESTION_PREFIX) {
        let title: String = request.tool_call.title.as_deref().unwrap_or("").trim().chars().take(400).collect();
        return AcpPermissionClassification::Question(AcpQuestion {
            title: if title.is_empty() { "Choose an option.".to_owned() } else { title },
            options: request
                .options
                .iter()
                .map(|option| AcpQuestionOption {
                    id: option.option_id.clone(),
                    label: option.name.chars().take(120).collect(),
                })
                .collect(),
        });
    }
    let mut warning = None;
    for option in &request.options {
        let message = option
            .meta
            .as_ref()
            .and_then(|meta| meta.get(SECURITY_WARNING_META))
            .and_then(|meta| meta.get("message"))
            .and_then(aiden_json::Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty());
        if let Some(message) = message {
            warning = Some(message.chars().take(600).collect());
            break;
        }
    }
    AcpPermissionClassification::Approval { warning }
}

/// `isAntigravitySubagentCall`.
pub fn is_antigravity_subagent_call(update: &ToolCallUpdate) -> bool {
    if update.meta.as_ref().and_then(|meta| meta.get("is_mcp_tool_call")).and_then(aiden_json::Value::as_bool)
        == Some(true)
    {
        return false;
    }
    if update.kind.is_some_and(|kind| kind != ToolKind::Other) {
        return false;
    }
    let title = update.title.as_deref().unwrap_or("").trim();
    title == "Running start_subagent" || title == "Run start_subagent?"
}

/// `createAntigravityDefinition`.
pub struct AntigravityDefinition {
    release: AcpRelease,
    env: EnvSnapshot,
    state_dir: Option<PathBuf>,
}

impl AntigravityDefinition {
    pub fn new(release: Option<AcpRelease>, env: EnvSnapshot) -> Self {
        Self { release: release.unwrap_or_else(antigravity_release), env, state_dir: None }
    }

    /// Reads the saved Google sign-in from `state_dir` at each launch (`options.hasSignIn`).
    pub fn with_state_dir(mut self, state_dir: PathBuf) -> Self {
        self.state_dir = Some(state_dir);
        self
    }
}

#[async_trait]
impl AcpHarnessDefinition for AntigravityDefinition {
    fn id(&self) -> &str {
        ANTIGRAVITY_PROVIDER_ID
    }
    fn label(&self) -> &str {
        ANTIGRAVITY_LABEL
    }
    fn publisher(&self) -> &str {
        ANTIGRAVITY_PUBLISHER
    }
    fn api(&self) -> &str {
        ANTIGRAVITY_API
    }
    fn agent_name(&self) -> &str {
        ANTIGRAVITY_AGENT_NAME
    }
    fn release(&self) -> &AcpRelease {
        &self.release
    }
    fn file_system(&self) -> bool {
        true
    }
    fn validate_initialize(&self, initialize: &InitializeResponse, expected_version: &str) -> Option<String> {
        let Some(info) = initialize.agent_info.as_ref().filter(|info| info.name == ANTIGRAVITY_AGENT_NAME) else {
            return Some("The installed runtime is not Google Antigravity.".to_owned());
        };
        let raw = info.version.as_deref().unwrap_or("");
        let version = raw.strip_prefix("agy_acp_server_").unwrap_or(raw);
        if version != expected_version {
            let shown = if version.is_empty() { "unknown" } else { version };
            return Some(format!(
                "The installed runtime is version {shown}, but Aiden expects {expected_version}. Reinstall it in Settings."
            ));
        }
        if initialize.protocol_version != 1 {
            return Some("The installed runtime speaks an unsupported protocol version.".to_owned());
        }
        let capabilities = initialize.agent_capabilities.as_ref();
        let resume = capabilities
            .and_then(|c| c.session_capabilities.as_ref())
            .and_then(|s| s.resume.as_ref())
            .is_some_and(|resume| !resume.is_null() && resume.as_bool() != Some(false));
        if !resume && !capabilities.is_some_and(|c| c.load_session) {
            return Some("The installed runtime cannot restore sessions.".to_owned());
        }
        if !initialize
            .auth_methods
            .iter()
            .any(|method| method.get("id").and_then(aiden_json::Value::as_str) == Some(ANTIGRAVITY_SIGN_IN_METHOD))
        {
            return Some("The installed runtime does not offer Google sign-in.".to_owned());
        }
        None
    }
    async fn prepare_launch(&self, context: &AcpLaunchContext) -> Result<AcpLaunchSpec, AcpHarnessError> {
        use std::os::unix::fs::DirBuilderExt;
        let state_dir = PathBuf::from(&context.state_dir);
        let profile = antigravity_profile_dir(&state_dir);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&profile)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, e.to_string()))?;
        let signed_in_purpose = matches!(
            context.purpose,
            crate::harness::AcpLaunchPurpose::Chat | crate::harness::AcpLaunchPurpose::Catalog
        );
        if signed_in_purpose && has_antigravity_sign_in(&state_dir) {
            ensure_signed_in_settings(&state_dir)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, e.to_string()))?;
        }
        let command = Path::new(&context.runtime_dir).join(&context.asset.executable).to_string_lossy().into_owned();
        let sep = std::path::MAIN_SEPARATOR;
        let tmp_dir_slash =
            if context.tmp_dir.ends_with(sep) { context.tmp_dir.clone() } else { format!("{}{sep}", context.tmp_dir) };
        let mut set = BTreeMap::new();
        set.insert("GEMINI_HOME".to_owned(), profile.to_string_lossy().into_owned());
        set.insert("AGY_ACP_FORCE_FILE_STORAGE".to_owned(), "1".to_owned());
        set.insert(
            "ANTIGRAVITY_HARNESS_PATH".to_owned(),
            Path::new(&context.runtime_dir).join(ANTIGRAVITY_HARNESS_MEMBER).to_string_lossy().into_owned(),
        );
        set.insert("PYTHONUNBUFFERED".to_owned(), "1".to_owned());
        set.insert("TMPDIR".to_owned(), tmp_dir_slash);
        set.insert("TEMP".to_owned(), context.tmp_dir.clone());
        set.insert("TMP".to_owned(), context.tmp_dir.clone());
        if let Some(hook) = &context.browser_hook {
            set.insert("BROWSER".to_owned(), hook.clone());
        }
        let platform = if cfg!(target_os = "macos") {
            ExecPlatform::Darwin
        } else if cfg!(target_os = "windows") {
            ExecPlatform::Windows
        } else {
            ExecPlatform::Linux
        };
        let env = build_child_environment(
            &ChildEnvironmentOptions { strip: ANTIGRAVITY_STRIPPED_ENV.iter().map(|k| (*k).to_owned()).collect(), set },
            &self.env,
            platform,
        );
        Ok(AcpLaunchSpec { command, args: context.asset.args.clone(), env })
    }
    fn native_mode_for(&self, permission: AcpHostPermission) -> Option<String> {
        match permission {
            AcpHostPermission::Full => Some("yolo".to_owned()),
            AcpHostPermission::Ask | AcpHostPermission::ReadOnly | AcpHostPermission::None => {
                Some("default".to_owned())
            }
        }
    }
    fn fallback_models(&self) -> Vec<Model> {
        fallback_antigravity_models()
    }
    fn project_models(&self, options: &[SessionConfigOption]) -> AcpModelProjection {
        let (config_id, choices) = model_choices_from_config(options);
        AcpModelProjection { models: project_native_models(&choices), model_config_id: config_id }
    }
    fn native_model_id(&self, model: &Model, reasoning: Option<&str>) -> String {
        native_antigravity_model_id(model, reasoning)
    }
    fn classify_permission(&self, request: &RequestPermissionRequest) -> AcpPermissionClassification {
        classify_antigravity_permission(request)
    }
    fn is_subagent_call(&self, update: &ToolCallUpdate) -> bool {
        is_antigravity_subagent_call(update)
    }
    fn detect_sign_in_prompt(&self, line: &str) -> bool {
        authorization_url_from_stderr(line).is_some()
    }
    fn host_instructions_preamble(&self) -> Option<&str> {
        Some(HOST_INSTRUCTIONS_PREAMBLE)
    }
}

/// Custom fetch callback for testing [`AntigravityService`] without touching the network.
pub type AntigravityFetchFn = Arc<
    dyn Fn(
            String,
            CancellationToken,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<AcpDownloadResponse, String>> + Send>>
        + Send
        + Sync,
>;

/// Options for [`AntigravityService::with_options`] (`AntigravityServiceOptions`).
pub struct AntigravityServiceOptions {
    pub base_dir: PathBuf,
    pub env: EnvSnapshot,
    pub release: Option<AcpRelease>,
    pub fetch: Option<AntigravityFetchFn>,
    pub platform: Option<AcpPlatformKey>,
}

/// Installer dependencies (`AntigravityService` constructor). Downloads happen only from
/// [`AntigravityService::install`], i.e. an explicit Install click (AGENTS.md "manual-only").
struct AntigravityInstallerDeps {
    /// Set right after the launcher exists: validation launches the extracted runtime (`this.validate`).
    validator: std::sync::OnceLock<std::sync::Weak<AntigravityValidator>>,
    custom_fetch: Option<AntigravityFetchFn>,
}

/// `AntigravityService.validate`: launch the extracted runtime and check its live ACP identity.
struct AntigravityValidator {
    launcher: Arc<AcpRuntimeLauncher>,
    definition: Arc<AntigravityDefinition>,
    release: AcpRelease,
}

impl AntigravityValidator {
    async fn validate(
        &self,
        runtime_dir: &Path,
        asset: &AcpPlatformAsset,
        cancel: CancellationToken,
    ) -> Result<(), String> {
        let cwd = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        let lease = crate::installer::AcpRuntimeLease::new(
            runtime_dir.to_path_buf(),
            asset.clone(),
            self.release.version.clone(),
            || {},
        );
        let launched = self
            .launcher
            .launch_with(
                crate::harness::AcpLaunchPurpose::Validate,
                &cwd.to_string_lossy(),
                crate::launcher::AcpLaunchObservers::default(),
                Some(lease),
            )
            .await
            .map_err(|e| e.message)?;
        let connection = crate::connection::AcpConnection::new(
            Arc::clone(launched.process()),
            None,
            crate::connection::AcpClientCapabilityOptions::default(),
        );
        let result = match connection.initialize(Some(&cancel)).await {
            Ok(initialize) => match self.definition.validate_initialize(&initialize, &self.release.version) {
                Some(reason) => Err(reason),
                None => Ok(()),
            },
            Err(error) => Err(error.message),
        };
        launched.dispose().await;
        result
    }
}

#[async_trait]
impl AcpInstallerDependencies for AntigravityInstallerDeps {
    async fn fetch(&self, url: &str, cancel: CancellationToken) -> Result<AcpDownloadResponse, String> {
        if let Some(custom) = &self.custom_fetch {
            return custom(url.to_owned(), cancel).await;
        }
        if cancel.is_cancelled() {
            return Err("cancelled".to_owned());
        }
        let url_owned = url.to_owned();
        let resp = tokio::task::spawn_blocking(move || ureq::Agent::new_with_defaults().get(&url_owned).call())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        // Stream the body in chunks so the installer reports determinate progress and can stop
        // mid-download on Cancel (TS streams `response.body`).
        let (tx, rx) = futures_channel_like::channel();
        let worker_cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::Read;
            #[allow(clippy::disallowed_methods, reason = "streams a download to disk")]
            let mut reader = resp.into_body().into_reader();
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                if worker_cancel.is_cancelled() {
                    break;
                }
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(Ok(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        drop(tx.send(Err(error)));
                        break;
                    }
                }
            }
        });
        Ok(AcpDownloadResponse { status, body: Some(Box::pin(futures_channel_like::into_stream(rx))) })
    }

    async fn free_bytes(&self, directory: &Path) -> Result<u64, String> {
        #[cfg(unix)]
        {
            let stat = rustix::fs::statvfs(directory).map_err(|e| e.to_string())?;
            Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
        }
        #[cfg(not(unix))]
        {
            drop(directory);
            Ok(10 * 1024 * 1024 * 1024)
        }
    }

    async fn validate(
        &self,
        runtime_dir: &Path,
        asset: &AcpPlatformAsset,
        cancel: CancellationToken,
    ) -> Result<(), String> {
        let validator = self
            .validator
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| "The agent runtime is shutting down.".to_owned())?;
        validator.validate(runtime_dir, asset, cancel).await
    }

    async fn after_extract(&self, runtime_dir: &Path) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let dir = runtime_dir.to_path_buf();
            drop(
                tokio::task::spawn_blocking(move || {
                    use aiden_core::spawn_lock::SpawnLocked as _;
                    std::process::Command::new("/usr/bin/xattr")
                        .arg("-dr")
                        .arg("com.apple.quarantine")
                        .arg(dir)
                        .output_locked()
                })
                .await,
            );
        }
        #[cfg(not(target_os = "macos"))]
        let _: &Path = runtime_dir;
        Ok(())
    }
}

/// A tiny unbounded channel → `Stream` adapter (tokio mpsc) for the download body.
mod futures_channel_like {
    pub type Item = Result<Vec<u8>, std::io::Error>;
    pub fn channel() -> (tokio::sync::mpsc::UnboundedSender<Item>, tokio::sync::mpsc::UnboundedReceiver<Item>) {
        tokio::sync::mpsc::unbounded_channel()
    }
    pub fn into_stream(
        mut rx: tokio::sync::mpsc::UnboundedReceiver<Item>,
    ) -> impl futures_util::Stream<Item = Item> + Send + 'static {
        futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
    }
}

/// Every launch first loads install state and sweeps crash leftovers once (`readyLauncher`).
struct ReadyLauncher {
    launcher: Arc<AcpRuntimeLauncher>,
    ready: Arc<ReadyGate>,
}

#[async_trait]
impl crate::launcher::AcpProcessLauncher for ReadyLauncher {
    async fn launch(
        &self,
        purpose: crate::harness::AcpLaunchPurpose,
        cwd: &str,
        observers: crate::launcher::AcpLaunchObservers,
    ) -> Result<Arc<dyn crate::launcher::AcpLaunchedProcess>, AcpHarnessError> {
        self.ready.ready().await;
        self.launcher.launch_with(purpose, cwd, observers, None).await
    }
}

/// `AntigravityService.ready()`: read install state and clean up after a previous crash. Idempotent.
struct ReadyGate {
    installer: Arc<AcpRuntimeInstaller>,
    launcher: Arc<AcpRuntimeLauncher>,
    loaded: tokio::sync::OnceCell<()>,
}

impl ReadyGate {
    async fn ready(&self) {
        self.loaded
            .get_or_init(|| async {
                self.installer.load().await;
                self.launcher.sweep().await;
            })
            .await;
    }
}

type ChangeListeners = Arc<Mutex<Vec<(u64, Arc<dyn Fn() + Send + Sync>)>>>;

/// Composition root used by `aiden-desktop` (`main/services/antigravity/service.ts`). Everything
/// lives under `<userData>/acp/antigravity`; the real `~/.gemini` is never touched.
pub struct AntigravityService {
    pub definition: Arc<AntigravityDefinition>,
    pub installer: Arc<AcpRuntimeInstaller>,
    pub launcher: Arc<AcpRuntimeLauncher>,
    pub runtime: Arc<AcpHarnessRuntime>,
    pub hosts: AcpHostRegistry,
    state_dir: PathBuf,
    ready: Arc<ReadyGate>,
    _validator: Arc<AntigravityValidator>,
    listeners: ChangeListeners,
    next_listener_id: std::sync::atomic::AtomicU64,
    override_status: Mutex<Option<AcpHarnessStatus>>,
    override_install_waiter: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    /// `stopping ??=`: the one shutdown every caller awaits.
    stopping: tokio::sync::OnceCell<()>,
}

impl AntigravityService {
    pub fn new(base_dir: impl Into<PathBuf>, env: EnvSnapshot, platform: Option<AcpPlatformKey>) -> Self {
        Self::with_options(AntigravityServiceOptions {
            base_dir: base_dir.into(),
            env,
            release: None,
            fetch: None,
            platform,
        })
    }

    pub fn with_options(options: AntigravityServiceOptions) -> Self {
        let base_dir = options.base_dir;
        let state_dir = base_dir.join("state");
        let release = options.release.unwrap_or_else(antigravity_release);
        let definition =
            Arc::new(AntigravityDefinition::new(Some(release.clone()), options.env).with_state_dir(state_dir.clone()));
        let deps =
            Arc::new(AntigravityInstallerDeps { validator: std::sync::OnceLock::new(), custom_fetch: options.fetch });
        let installer = Arc::new(AcpRuntimeInstaller::new(
            release.clone(),
            options.platform.or_else(host_platform_key),
            base_dir.join("runtime"),
            Arc::clone(&deps) as Arc<dyn AcpInstallerDependencies>,
        ));
        let ledger = Arc::new(AcpPidLedger::new(base_dir.join("processes.json"), None, None));
        let launcher = Arc::new(AcpRuntimeLauncher::new(crate::launcher::AcpLauncherOptions {
            definition: Arc::clone(&definition) as Arc<dyn AcpHarnessDefinition>,
            installer: Arc::clone(&installer),
            state_dir: state_dir.clone(),
            tmp_root: base_dir.join("tmp"),
            ledger,
            browser_url_marker: Some(AUTH_URL_MARKER.to_owned()),
        }));
        let validator = Arc::new(AntigravityValidator {
            launcher: Arc::clone(&launcher),
            definition: Arc::clone(&definition),
            release,
        });
        drop(deps.validator.set(Arc::downgrade(&validator)));
        let ready = Arc::new(ReadyGate {
            installer: Arc::clone(&installer),
            launcher: Arc::clone(&launcher),
            loaded: tokio::sync::OnceCell::new(),
        });
        let hosts = AcpHostRegistry::new();
        let sessions = Arc::new(AcpSessionStore::new(base_dir.join("sessions.json"), None));
        let runtime = AcpHarnessRuntime::new(
            Arc::clone(&definition) as Arc<dyn AcpHarnessDefinition>,
            Arc::new(ReadyLauncher { launcher: Arc::clone(&launcher), ready: Arc::clone(&ready) })
                as Arc<dyn crate::launcher::AcpProcessLauncher>,
            hosts.clone(),
            sessions,
            AcpRuntimeOptions::default(),
        );
        let listeners: ChangeListeners = Arc::new(Mutex::new(Vec::new()));
        {
            let listeners_inst = Arc::clone(&listeners);
            installer.on_change(move |_| {
                notify_listeners(&listeners_inst);
            });
            let listeners_rt = Arc::clone(&listeners);
            runtime.set_on_sign_in_lost(Arc::new(move || {
                notify_listeners(&listeners_rt);
            }));
        }
        Self {
            definition,
            installer,
            launcher,
            runtime,
            hosts,
            state_dir,
            ready,
            _validator: validator,
            listeners,
            next_listener_id: std::sync::atomic::AtomicU64::new(1),
            override_status: Mutex::new(None),
            override_install_waiter: Mutex::new(None),
            stopping: tokio::sync::OnceCell::new(),
        }
    }

    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.next_listener_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).push((id, Arc::new(listener)));
        id
    }

    pub fn remove_listener(&self, id: u64) {
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).retain(|(k, _)| *k != id);
    }

    fn notify(&self) {
        notify_listeners(&self.listeners);
    }

    /// `ready()`: read install state and sweep crash leftovers once.
    pub async fn ready(&self) {
        self.ready.ready().await;
    }

    /// `status()` (loads install state first, so an installed runtime reads as installed after a restart).
    pub async fn status(&self) -> AcpHarnessStatus {
        if !self.has_status_override() {
            self.ready().await;
        }
        self.current_status()
    }

    /// `install()`: the explicit, user-initiated download.
    pub async fn install(&self) -> Result<(), AcpHarnessError> {
        self.ready().await;
        self.installer.install().await
    }

    /// Interactive Google sign-in (`AntigravityService.signIn`).
    pub async fn sign_in(&self, interaction: Arc<dyn AntigravityAuthInteraction>) -> Result<(), AcpHarnessError> {
        self.ready().await;
        if !matches!(self.installer.state(), AcpRuntimeState::Installed { .. }) {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                format!("Install {ANTIGRAVITY_LABEL} in Settings → Models & Providers → Providers before signing in."),
            ));
        }
        let cwd = self.scratch_dir();
        let launcher = Arc::clone(&self.launcher);
        let cwd_for_launch = cwd.clone();
        sign_in_with_google(
            interaction,
            &cwd,
            Arc::new(move |on_raw_stderr_line| {
                let launcher = Arc::clone(&launcher);
                let cwd = cwd_for_launch.clone();
                Box::pin(async move {
                    launcher
                        .launch_with(
                            AcpLaunchPurpose::Auth,
                            &cwd,
                            AcpLaunchObservers {
                                on_raw_stderr_line: Some(on_raw_stderr_line),
                                ..AcpLaunchObservers::default()
                            },
                            None,
                        )
                        .await
                })
            }),
        )
        .await?;
        self.notify();
        Ok(())
    }

    /// Sign out of Google and remove local credentials (`AntigravityService.signOut`).
    pub async fn sign_out(&self) {
        self.ready().await;
        let reopen = self.runtime.close_admission().await;
        let installed = matches!(self.installer.state(), AcpRuntimeState::Installed { .. });
        let launch: Option<crate::antigravity_auth::SignOutLaunchFn> = if installed {
            let launcher = Arc::clone(&self.launcher);
            let cwd = self.scratch_dir();
            Some(Arc::new(move || {
                let launcher = Arc::clone(&launcher);
                let cwd = cwd.clone();
                Box::pin(async move {
                    launcher.launch_with(AcpLaunchPurpose::Auth, &cwd, AcpLaunchObservers::default(), None).await
                })
            }))
        } else {
            None
        };
        sign_out_of_google(&self.state_dir, launch).await;
        drop(reopen);
        self.notify();
    }

    /// Live model discovery after install + sign-in (`AntigravityService.discoverModels`).
    pub async fn discover_models(&self, cancel: CancellationToken) -> Result<Vec<Model>, AcpHarnessError> {
        self.ready().await;
        if !matches!(self.installer.state(), AcpRuntimeState::Installed { .. }) || !self.has_sign_in() {
            return Ok(Vec::new());
        }
        let projection = self.runtime.discover_models(&self.scratch_dir(), Some(cancel)).await?;
        Ok(projection.models)
    }

    /// Build the [`AcpHarnessProvider`] backed by this service (`createAcpHarnessProvider`).
    pub fn create_provider(self: &Arc<Self>) -> Arc<AcpHarnessProvider> {
        let rt = Arc::clone(&self.runtime);
        let stream_fn: crate::provider::AcpStreamFn =
            Arc::new(move |model, context, options| rt.stream(model, context.clone(), options.clone(), None));
        let sign_in: Arc<dyn AcpProviderSignIn> = Arc::new(AntigravityProviderSignIn);
        let discoverer: Arc<dyn AcpModelDiscoverer> =
            Arc::new(AntigravityProviderDiscoverer { service: Arc::downgrade(self) });
        Arc::new(AcpHarnessProvider::new(
            Arc::clone(&self.definition) as Arc<dyn AcpHarnessDefinition>,
            stream_fn,
            sign_in,
            discoverer,
            None,
        ))
    }

    /// App quit (`shutdown()`): stops installs and every agent process the launcher started.
    /// Idempotent (`stopping ??=`): later and concurrent callers await the first shutdown, and
    /// the launcher and the runtime stop side by side (`Promise.allSettled`).
    pub async fn shutdown(&self) {
        self.stopping
            .get_or_init(|| async {
                self.installer.cancel();
                tokio::join!(self.launcher.shutdown(), self.runtime.close());
            })
            .await;
    }

    fn scratch_dir(&self) -> String {
        std::fs::canonicalize(std::env::temp_dir())
            .unwrap_or_else(|_| std::env::temp_dir())
            .to_string_lossy()
            .into_owned()
    }

    /// `hasAntigravitySignIn`: a saved token under the isolated profile.
    pub fn has_sign_in(&self) -> bool {
        has_antigravity_sign_in(&self.state_dir)
    }

    /// Renderer-safe status projection (sync, never starts a download or agent).
    pub fn current_status(&self) -> AcpHarnessStatus {
        if let Some(ov) = self.override_status.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return ov;
        }
        let state = self.installer.state();
        AcpHarnessStatus {
            provider_id: ANTIGRAVITY_PROVIDER_ID.to_owned(),
            publisher: Some(ANTIGRAVITY_PUBLISHER.to_owned()),
            runtime: project_runtime(&state, self.installer.download_host().as_deref()),
            signed_in: self.has_sign_in(),
            busy: self.runtime.busy(),
        }
    }

    /// Test/e2e seam: push an explicit status override (equivalent to TS `stubAgentRuntime`/`sendAgentRuntime`).
    pub fn set_status_override(&self, status: Option<AcpHarnessStatus>) {
        *self.override_status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }

    pub fn has_status_override(&self) -> bool {
        self.override_status.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Blocks a worker thread running a stubbed install until [`Self::finish_override_install`] is called.
    pub fn wait_override_install(&self) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        *self.override_install_waiter.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        rx.recv_timeout(std::time::Duration::from_secs(30)).ok();
    }

    /// Resolves a pending stubbed install (TS `sendAgentRuntime(..., finishInstall = true)`).
    pub fn finish_override_install(&self) {
        if let Some(tx) = self.override_install_waiter.lock().unwrap_or_else(|e| e.into_inner()).take() {
            tx.try_send(()).ok();
        }
    }

    pub async fn remove_runtime(&self) -> Result<(), AcpHarnessError> {
        if let Some(ov) = self.override_status.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            ov.runtime.status = AcpHarnessRuntimeStatus::NotInstalled;
            return Ok(());
        }
        self.ready().await;
        if self.runtime.busy() {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "Stop running Antigravity chats before removing the runtime.",
            ));
        }
        self.runtime.close_sessions().await;
        self.installer.remove().await
    }

    pub fn cancel_install(&self) {
        self.installer.cancel();
    }

    pub fn runtime_state(&self) -> AcpRuntimeState {
        self.installer.state()
    }
}

fn notify_listeners(listeners: &ChangeListeners) {
    let snapshot: Vec<Arc<dyn Fn() + Send + Sync>> =
        listeners.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, cb)| Arc::clone(cb)).collect();
    for cb in snapshot {
        cb();
    }
}

struct AntigravityProviderSignIn;

#[async_trait]
impl AcpProviderSignIn for AntigravityProviderSignIn {
    fn name(&self) -> &str {
        "Google account"
    }

    fn login_label(&self) -> &str {
        "Sign in with Google"
    }

    async fn sign_in(&self, _cancel: CancellationToken) -> Result<(), AcpHarnessError> {
        Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Auth,
            "Use AntigravityService::sign_in with an interactive UI channel.",
        ))
    }
}

struct AntigravityProviderDiscoverer {
    service: std::sync::Weak<AntigravityService>,
}

#[async_trait]
impl AcpModelDiscoverer for AntigravityProviderDiscoverer {
    async fn discover_models(&self, cancel: CancellationToken) -> Result<Vec<Model>, AcpHarnessError> {
        let Some(service) = self.service.upgrade() else {
            return Ok(Vec::new());
        };
        service.discover_models(cancel).await
    }
}
