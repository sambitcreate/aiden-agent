//! Bot file tool router (`main/services/bot-file-tool-router.ts`).
//!
//! One non-duplicated file surface (`read_file`, `list_dir`, `glob`, `grep`, `edit_file`,
//! `write_file`) across a Bot's exact roots. The model picks an opaque location id; the router adds
//! the protected-root, temporary-privacy and skill-folder fences and hands the call unchanged to
//! `aiden_tools::coding::build_pinned_coding_tools`, which owns traversal, symlink, secret-file,
//! hook-settings and root-identity checks.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use aiden_core::SystemClock;
use aiden_fs::private::resolve_lexically;
use aiden_json::{Object, Value, json};
use aiden_tools::coding::{AssertReadPath, CodingToolsOptions, PinnedWorkspaceIdentity, build_pinned_coding_tools};
use aiden_tools::foreground::ReadScope;
use aiden_tools::seam::{Execute, ToolCall, ToolError, ToolResult, ToolSpec};
use regex::Regex;
use serde::{Deserialize, Serialize};

const READ_REFUSAL: &str =
    "Aiden's private Bot session, memory and settings files cannot be read through temporary access.";
const WRITE_REFUSAL: &str = "Aiden manages Bot session and memory files and its own settings files; file tools cannot change them. Settings change only in Aiden's Settings.";
const UNKNOWN_LOCATION: &str = "That file location is not enabled for this Bot chat.";

/// Ordered list of the 6 Bot file tool names.
pub const BOT_FILE_TOOL_NAMES: [&str; 6] = ["read_file", "list_dir", "glob", "grep", "edit_file", "write_file"];

/// Access level for a Bot file tool location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotFileToolAccess {
    /// Read-only access.
    Read,
    /// Read and write access.
    Write,
}

/// Pinned filesystem identity for a workspace root (`PinnedWorkspaceRootIdentity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedWorkspaceRootIdentity {
    /// Decimal device ID.
    pub device: String,
    /// Decimal inode number.
    pub inode: String,
}

/// A main-owned file tool location (`BotFileToolLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFileToolLocation {
    /// Opaque, main-owned identifier (never interpreted as a path).
    pub id: String,
    /// Short, main-owned display label safe to disclose to the model.
    pub label: String,
    /// Absolute root retained only in main. Never included in tool schemas.
    pub root: PathBuf,
    /// Optional expected filesystem identity captured by authority resolver.
    pub expected_identity: Option<PinnedWorkspaceRootIdentity>,
    /// Optional read/write access ceiling (defaults to write).
    pub access: Option<BotFileToolAccess>,
}

/// Late-resolved location alias (`lateLocation` / `lateLocations`).
pub struct BotFileToolLateLocation {
    /// Opaque identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Per-call resolver.
    pub resolve: Arc<dyn Fn() -> Result<Option<BotFileToolLocation>, String> + Send + Sync>,
}

/// Protected root entry (`BotFileToolProtectedRoot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotFileToolProtectedRoot {
    /// Entire directory or file is protected from writes.
    Path(PathBuf),
    /// Directory is protected except for listed subdirectories.
    WithExceptions {
        /// Protected root directory.
        root: PathBuf,
        /// Writable subdirectories inside `root`.
        except: Vec<PathBuf>,
    },
}

/// Options for `build_bot_file_tools`.
pub struct BotFileToolRouterOptions {
    /// Default enabled location when `location` is omitted.
    pub default_location: BotFileToolLocation,
    /// Additional fixed locations.
    pub additional_locations: Vec<BotFileToolLocation>,
    /// Optional single late location alias.
    pub late_location: Option<BotFileToolLateLocation>,
    /// Additional late location aliases.
    pub late_locations: Vec<BotFileToolLateLocation>,
    /// Override process-wide protected roots.
    pub protected_roots: Option<Arc<dyn Fn() -> Vec<BotFileToolProtectedRoot> + Send + Sync>>,
    /// Override process-wide temporary private roots.
    pub temporary_private_roots: Option<Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>>,
    /// Callback invoked after a successful `write_file` or `edit_file`.
    pub on_write: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
    /// `ownerKey` (`bot:<id>`): one stuck read holds up only this Bot.
    pub reads: ReadScope,
}

type ProtectedRootsProvider = Arc<dyn Fn() -> Vec<BotFileToolProtectedRoot> + Send + Sync>;
type PrivateRootsProvider = Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

fn process_protected_roots_cell() -> &'static RwLock<ProtectedRootsProvider> {
    static CELL: OnceLock<RwLock<ProtectedRootsProvider>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(Arc::new(Vec::new)))
}

fn process_temporary_private_roots_cell() -> &'static RwLock<PrivateRootsProvider> {
    static CELL: OnceLock<RwLock<PrivateRootsProvider>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(Arc::new(Vec::new)))
}

/// Register process-wide protected roots (`setBotFileToolProtectedRoots`).
pub fn set_bot_file_tool_protected_roots(provider: ProtectedRootsProvider) {
    *process_protected_roots_cell().write().unwrap_or_else(|e| e.into_inner()) = provider;
}

/// Register process-wide temporary private roots (`setBotFileToolTemporaryPrivateRoots`).
pub fn set_bot_file_tool_temporary_private_roots(provider: PrivateRootsProvider) {
    *process_temporary_private_roots_cell().write().unwrap_or_else(|e| e.into_inner()) = provider;
}

/// Bot service storage protected root (`botServiceProtectedRoot`).
pub fn bot_service_protected_root(directory: &Path) -> BotFileToolProtectedRoot {
    BotFileToolProtectedRoot::WithExceptions { root: directory.to_path_buf(), except: vec![directory.join("homes")] }
}

/// CLI Bot protected roots (`cliBotProtectedRoots`).
pub fn cli_bot_protected_roots(agent_dir: &Path, config_dir: &Path) -> Vec<BotFileToolProtectedRoot> {
    let mut out = vec![
        BotFileToolProtectedRoot::Path(agent_dir.join("bots")),
        bot_service_protected_root(&agent_dir.join("bot-service")),
        BotFileToolProtectedRoot::Path(agent_dir.join("authority")),
        BotFileToolProtectedRoot::Path(config_dir.join("config.json")),
    ];
    for name in [
        "settings.json",
        "aiden.json",
        "auth.json",
        "credentials",
        "models.json",
        "mcp.json",
        "aiden-mcp.json",
        "workspaces.json",
        "remote.json",
        "web-search.json",
        "speech.json",
        "telegram.json",
        "hooks",
    ] {
        out.push(BotFileToolProtectedRoot::Path(agent_dir.join(name)));
    }
    out
}

/// Desktop Bot protected roots (`desktopBotProtectedRoots`).
pub fn desktop_bot_protected_roots(
    profile_dir: &Path,
    config_dir: &Path,
    service_dir: &Path,
) -> Vec<BotFileToolProtectedRoot> {
    vec![
        BotFileToolProtectedRoot::Path(profile_dir.join("bots")),
        BotFileToolProtectedRoot::Path(profile_dir.join("bots.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("tool-approval-rules.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("bot-folder-grants.json")),
        bot_service_protected_root(service_dir),
        BotFileToolProtectedRoot::Path(config_dir.join("config.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("settings.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("config.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("provider-model-cache.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("image-generation-settings.json")),
        BotFileToolProtectedRoot::Path(profile_dir.join("hooks")),
    ]
}

/// Whole app-owned private directories (`botAccessPrivateRoots`).
pub fn bot_access_private_roots(user_data: &Path, config_dir: &Path) -> Vec<PathBuf> {
    vec![resolve(user_data), resolve(config_dir)]
}

/// `path.resolve` of a main-owned absolute path.
fn resolve(path: &Path) -> PathBuf {
    resolve_lexically(path, Path::new("/"))
}

/// The real path `target` resolves to, following links through its nearest existing ancestor. Only
/// a missing path walks up; any other failure (a link loop, a folder that cannot be searched) is an
/// error, so a fence that cannot tell where a path leads refuses it.
fn real_target(target: &Path) -> io::Result<PathBuf> {
    let resolved = resolve(target);
    let mut missing = Vec::new();
    let mut current = resolved.clone();
    loop {
        match fs::canonicalize(&current) {
            Ok(mut real) => {
                real.extend(missing.into_iter().rev());
                return Ok(real);
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                let (Some(parent), Some(name)) = (current.parent(), current.file_name()) else {
                    return Ok(resolved);
                };
                missing.push(name.to_os_string());
                current = parent.to_path_buf();
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether `target` lands in a protected root and in none of that root's exceptions.
fn is_protected(target: &Path, roots: &[BotFileToolProtectedRoot]) -> io::Result<bool> {
    if roots.is_empty() {
        return Ok(false);
    }
    let target = real_target(target)?;
    for entry in roots {
        let (root, except): (&Path, &[PathBuf]) = match entry {
            BotFileToolProtectedRoot::Path(root) => (root, &[]),
            BotFileToolProtectedRoot::WithExceptions { root, except } => (root, except),
        };
        if !target.starts_with(real_target(root)?) {
            continue;
        }
        let mut excepted = false;
        for open in except {
            excepted |= target.starts_with(real_target(open)?);
        }
        if !excepted {
            return Ok(true);
        }
    }
    Ok(false)
}

fn task_protected_roots(
    roots: &[BotFileToolProtectedRoot],
    default_location: &BotFileToolLocation,
    private_roots: &[PathBuf],
) -> io::Result<Vec<BotFileToolProtectedRoot>> {
    let mut own_home_exceptions = Vec::new();
    let fixed = real_target(&default_location.root)?;
    let default_resolved = resolve(&default_location.root);
    let mut narrowed = Vec::with_capacity(roots.len() + private_roots.len());
    for entry in roots {
        match entry {
            BotFileToolProtectedRoot::Path(p) => narrowed.push(BotFileToolProtectedRoot::Path(p.clone())),
            BotFileToolProtectedRoot::WithExceptions { root, except } => {
                let mut kept = Vec::new();
                if fixed == default_resolved {
                    for open in except {
                        let canonical_open = real_target(open)?;
                        if fixed != canonical_open && fixed.starts_with(&canonical_open) {
                            kept.push(fixed.clone());
                            own_home_exceptions.push(fixed.clone());
                        }
                    }
                }
                narrowed.push(BotFileToolProtectedRoot::WithExceptions { root: root.clone(), except: kept });
            }
        }
    }
    for pr in private_roots {
        narrowed
            .push(BotFileToolProtectedRoot::WithExceptions { root: pr.clone(), except: own_home_exceptions.clone() });
    }
    Ok(narrowed)
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn skill_dir_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\\/])(?:\.aiden[\\/]skills?|\.claude[\\/]skills|\.agents)(?:[\\/]|$)").expect("regex")
    })
}

/// Whether a write lands in a folder the skill loaders read (`writesIntoSkillDirectory`). A Bot
/// proposes a skill (`propose_skill`) and the person approves it; it never writes one itself.
pub fn writes_into_skill_directory(location_root: &Path, supplied: Option<&str>) -> io::Result<bool> {
    let Some(supplied) = supplied else { return Ok(false) };
    let lexical = resolve_lexically(Path::new(supplied), location_root);
    let target = real_target(&lexical)?;
    Ok(skill_dir_regex().is_match(&target.to_string_lossy()) || skill_dir_regex().is_match(&lexical.to_string_lossy()))
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn safe_opaque_id(id: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$").expect("regex"));
    re.is_match(id)
}

fn safe_label(label: &str) -> bool {
    let chars: Vec<char> = label.chars().collect();
    if chars.is_empty() || chars.len() > 80 {
        return false;
    }
    if label.trim() != label {
        return false;
    }
    if chars.iter().any(|c| (*c as u32) <= 0x1f || (*c as u32) == 0x7f) {
        return false;
    }
    if label.contains('/') || label.contains('\\') || label.starts_with('~') {
        return false;
    }
    if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        return false;
    }
    true
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn is_valid_decimal_id(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(?:0|[1-9][0-9]*)$").expect("regex"));
    re.is_match(s)
}

fn checked_location(loc: &BotFileToolLocation, role: &str) -> Result<BotFileToolLocation, String> {
    if !safe_opaque_id(&loc.id) {
        return Err(format!("{role} must have a safe opaque location id."));
    }
    if !safe_label(&loc.label) {
        return Err(format!("{role} must have a short, safe display label."));
    }
    if !loc.root.is_absolute() {
        return Err(format!("{role} must have an absolute root."));
    }
    if let Some(ref ident) = loc.expected_identity
        && (!is_valid_decimal_id(&ident.device) || !is_valid_decimal_id(&ident.inode))
    {
        return Err(format!("{role} must have a valid filesystem identity."));
    }
    Ok(BotFileToolLocation {
        id: loc.id.clone(),
        label: loc.label.clone(),
        root: resolve(&loc.root),
        expected_identity: loc.expected_identity.clone(),
        access: loc.access,
    })
}

#[derive(Clone)]
struct PreparedLocation {
    location: BotFileToolLocation,
    tools: Arc<HashMap<&'static str, ToolSpec>>,
}

impl PreparedLocation {
    /// `underlyingTools`: the pinned coding tools for this root, shell excluded.
    fn prepare(
        location: BotFileToolLocation,
        assert_read_path: Option<AssertReadPath>,
        reads: &ReadScope,
    ) -> Result<Self, ToolError> {
        // The environment only reaches `run_command`, which is never routed.
        let mut options = CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new()));
        options.assert_read_path = assert_read_path;
        options.reads = reads.clone();
        let expected = location.expected_identity.as_ref().map(|identity| PinnedWorkspaceIdentity {
            device: identity.device.clone(),
            inode: identity.inode.clone(),
            canonical: None,
            birthtime: None,
        });
        let mut built = build_pinned_coding_tools(&location.root, options, expected.as_ref())?;
        let mut tools = HashMap::new();
        for name in BOT_FILE_TOOL_NAMES {
            let Some(index) = built.iter().position(|tool| tool.name == name) else {
                return Err(ToolError::new(format!("Missing underlying Bot file tool: {name}.")));
            };
            tools.insert(name, built.swap_remove(index));
        }
        Ok(Self { location, tools: Arc::new(tools) })
    }
}

fn is_writing_tool(name: &str) -> bool {
    matches!(name, "write_file" | "edit_file")
}

fn location_parameter(locations: &[(String, String)]) -> Value {
    let summary =
        locations
            .iter()
            .enumerate()
            .map(|(index, (id, label))| {
                if index == 0 { format!("{id} ({label}, default enabled location)") } else { format!("{id} ({label})") }
            })
            .collect::<Vec<_>>()
            .join(", ");
    let description =
        format!("Opaque location id. Omit to use the default enabled location. Available locations: {summary}.");
    if let [(id, _)] = locations {
        return json!({"type": "string", "const": id.as_str(), "description": description});
    }
    let choices: Vec<Value> = locations
        .iter()
        .map(|(id, label)| json!({"type": "string", "const": id.as_str(), "description": label.as_str()}))
        .collect();
    json!({"anyOf": choices, "title": "Bot file location", "description": description})
}

/// `routedParameters`: the underlying schema plus `location`, closed to anything else.
fn routed_parameters(tool: &ToolSpec, locations: &[(String, String)]) -> Result<Value, String> {
    let unsupported = || format!("Bot file tool {} has an unsupported parameter schema.", tool.name);
    let mut parameters = tool.parameters.as_object().cloned().ok_or_else(unsupported)?;
    let properties = parameters.get_mut("properties").and_then(Value::as_object_mut).ok_or_else(unsupported)?;
    properties.insert("location", location_parameter(locations));
    parameters.insert("additionalProperties", Value::Bool(false));
    Ok(Value::Object(parameters))
}

struct Router {
    default_location: BotFileToolLocation,
    fixed: HashMap<String, PreparedLocation>,
    late: HashMap<String, BotFileToolLateLocation>,
    protected_roots: Option<ProtectedRootsProvider>,
    temporary_private_roots: Option<PrivateRootsProvider>,
    on_write: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
    reads: ReadScope,
}

fn fence_error(error: &io::Error) -> ToolError {
    ToolError::new(error.to_string())
}

impl Router {
    fn protected_roots(&self) -> Vec<BotFileToolProtectedRoot> {
        match &self.protected_roots {
            Some(provider) => provider(),
            None => {
                let provider = process_protected_roots_cell().read().unwrap_or_else(|e| e.into_inner()).clone();
                provider()
            }
        }
    }

    fn temporary_private_roots(&self) -> Vec<PathBuf> {
        match &self.temporary_private_roots {
            Some(provider) => provider(),
            None => {
                let provider = process_temporary_private_roots_cell().read().unwrap_or_else(|e| e.into_inner()).clone();
                provider()
            }
        }
    }

    /// The location a call runs in and, for a temporary one, the roots fenced from it.
    fn select(
        &self,
        supplied: Option<&str>,
    ) -> Result<(PreparedLocation, Option<Arc<Vec<BotFileToolProtectedRoot>>>), ToolError> {
        let unknown = || ToolError::new(UNKNOWN_LOCATION);
        if let Some(fixed) = self.fixed.get(supplied.unwrap_or(&self.default_location.id)) {
            return Ok((fixed.clone(), None));
        }
        let late = supplied.and_then(|id| self.late.get(id)).ok_or_else(unknown)?;
        let resolved = (late.resolve)().map_err(ToolError::new)?.ok_or_else(|| {
            ToolError::new("Nothing extra is allowed for this task yet. Ask with request_access first.")
        })?;
        if resolved.id != late.id {
            return Err(unknown());
        }
        let checked = checked_location(&resolved, "Task location").map_err(ToolError::new)?;
        let roots = Arc::new(
            task_protected_roots(&self.protected_roots(), &self.default_location, &self.temporary_private_roots())
                .map_err(|e| fence_error(&e))?,
        );
        let fenced = Arc::clone(&roots);
        let assert_read_path: AssertReadPath = Arc::new(move |canonical| match is_protected(canonical, &fenced) {
            Ok(false) => Ok(()),
            Ok(true) => Err(READ_REFUSAL.to_owned()),
            Err(error) => Err(error.to_string()),
        });
        Ok((PreparedLocation::prepare(checked, Some(assert_read_path), &self.reads)?, Some(roots)))
    }

    /// `redactLocationRoots`: no absolute root reaches the model.
    fn redact(&self, mut error: ToolError, selected: &BotFileToolLocation) -> ToolError {
        for location in self.fixed.values().map(|prepared| &prepared.location).chain([selected]) {
            for root in [fs::canonicalize(&location.root).ok(), Some(location.root.clone())].into_iter().flatten() {
                if root != Path::new("/") {
                    error.message = error.message.replace(root.to_string_lossy().as_ref(), "[enabled location]");
                }
            }
        }
        error
    }

    fn execute(
        &self,
        name: &'static str,
        call: &ToolCall,
        run: impl Fn(&ToolSpec, &ToolCall) -> Result<ToolResult, ToolError>,
    ) -> Result<ToolResult, ToolError> {
        let unknown = || ToolError::new(UNKNOWN_LOCATION);
        let mut arguments: Object = call.arguments.as_object().cloned().ok_or_else(unknown)?;
        let supplied = match arguments.remove("location") {
            None => None,
            Some(value) => Some(value.as_str().ok_or_else(unknown)?.to_owned()),
        };
        let (selected, temporary_roots) = self.select(supplied.as_deref())?;
        let underlying = selected.tools.get(name).ok_or_else(unknown)?;
        let writing = is_writing_tool(name);
        let path = arguments.get("path").and_then(Value::as_str).map(str::to_owned);
        let target = path.as_deref().map(|path| resolve_lexically(Path::new(path), &selected.location.root));
        let lands_in = |roots: &[BotFileToolProtectedRoot]| match &target {
            Some(target) => is_protected(target, roots).map_err(|e| fence_error(&e)),
            None => Ok(false),
        };
        if let Some(roots) = &temporary_roots
            && !writing
            && lands_in(roots)?
        {
            return Err(ToolError::new(READ_REFUSAL));
        }
        if writing {
            if selected.location.access == Some(BotFileToolAccess::Read) {
                return Err(ToolError::new(
                    "This task allows reading this folder only. Ask with request_access before changing it.",
                ));
            }
            let refused = match &temporary_roots {
                Some(roots) => lands_in(roots)?,
                None => lands_in(&self.protected_roots())?,
            };
            if refused {
                return Err(ToolError::new(WRITE_REFUSAL));
            }
            if writes_into_skill_directory(&selected.location.root, path.as_deref()).map_err(|e| fence_error(&e))? {
                return Err(ToolError::new("Skills need the person's OK. Use propose_skill instead."));
            }
        }
        let routed = ToolCall { id: call.id.clone(), arguments: Value::Object(arguments) };
        let result = run(underlying, &routed).map_err(|error| self.redact(error, &selected.location))?;
        // Told before the call returns, so the journal holds the version this call left.
        if writing
            && let Some(on_write) = &self.on_write
            && let Some(written) = target.and_then(|target| real_target(&target).ok())
        {
            on_write(&written);
        }
        Ok(result)
    }
}

/// Build the routed Bot file tools (`buildBotFileTools`), in `BOT_FILE_TOOL_NAMES` order.
pub fn build_bot_file_tools(options: BotFileToolRouterOptions) -> Result<Vec<ToolSpec>, String> {
    let default_location = checked_location(&options.default_location, "Default location")?;
    let mut locations = vec![default_location.clone()];
    for (index, location) in options.additional_locations.iter().enumerate() {
        locations.push(checked_location(location, &format!("Additional location {}", index + 1))?);
    }
    let mut ids = HashSet::new();
    let mut roots = HashSet::new();
    for location in &locations {
        if !ids.insert(location.id.clone()) {
            return Err(format!("Duplicate Bot file location id: {}.", location.id));
        }
        if !roots.insert(location.root.clone()) {
            return Err("Each Bot file location must resolve to a unique root.".to_owned());
        }
    }
    let mut schema_locations: Vec<(String, String)> =
        locations.iter().map(|location| (location.id.clone(), location.label.clone())).collect();
    let mut fixed = HashMap::new();
    for location in locations {
        let prepared = PreparedLocation::prepare(location, None, &options.reads).map_err(|error| error.message)?;
        fixed.insert(prepared.location.id.clone(), prepared);
    }
    let mut late = HashMap::new();
    for location in options.late_location.into_iter().chain(options.late_locations) {
        if ids.contains(&location.id)
            || late.contains_key(&location.id)
            || !safe_opaque_id(&location.id)
            || !safe_label(&location.label)
        {
            return Err("Invalid late Bot file location.".to_owned());
        }
        schema_locations.push((location.id.clone(), location.label.clone()));
        late.insert(location.id.clone(), location);
    }
    let default_tools = fixed.get(&default_location.id).map(|prepared| Arc::clone(&prepared.tools)).unwrap_or_default();
    let router = Arc::new(Router {
        default_location,
        fixed,
        late,
        protected_roots: options.protected_roots,
        temporary_private_roots: options.temporary_private_roots,
        on_write: options.on_write,
        reads: options.reads,
    });
    BOT_FILE_TOOL_NAMES
        .into_iter()
        .map(|name| {
            let base =
                default_tools.get(name).ok_or_else(|| format!("Missing underlying Bot file tool: {name}."))?;
            let router = Arc::clone(&router);
            let execute: Execute = Arc::new(move |call, signal| router.execute(name, call, |tool, routed| tool.call(routed, signal)));
            let mut tool = base.clone();
            tool.description = format!(
                "{} Choose an enabled location with the opaque location field; omit it for the default enabled location.",
                base.description
            );
            tool.parameters = routed_parameters(base, &schema_locations)?;
            tool.execute = execute;
            Ok(tool)
        })
        .collect()
}
