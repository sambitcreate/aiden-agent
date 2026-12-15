//! Bot access target resolution (`main/services/bot-runtime/bot-access-target.ts`).

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::contracts::{
    BOT_ACCESS_LABEL_MAX_CHARS, BOT_ACCESS_PATH_MAX_BYTES, BOT_ACCESS_PLACE_MAX_CHARS, BOT_WHOLE_MAC_REQUEST,
    without_bot_handoff_controls,
};
use crate::error::{BotError, BotResult};

pub use aiden_bots::file_tool_router::{BotFileToolAccess, BotFileToolLocation};
pub use aiden_bots::plans::domain::{ApprovedRoot, is_path_inside};

/// `botAccessPrivateRoots`: whole app-owned directories shared by target validation and temporary
/// file access.
pub fn bot_access_private_roots(user_data: &Path, config_directory: &Path) -> Vec<PathBuf> {
    aiden_bots::file_tool_router::bot_access_private_roots(user_data, config_directory)
}

/// `BotAccessAlways`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAccessAlways {
    /// An existing approved root.
    Existing {
        /// Approved root id.
        root_id: String,
    },
    /// A new approved root.
    New,
    /// Not offerable.
    None {
        /// Why not.
        reason: BotAccessAlwaysReason,
    },
}

/// Why Always is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotAccessAlwaysReason {
    /// Covered by an approved root.
    Covered,
    /// Overlaps an approved root.
    Overlaps,
    /// The home folder.
    Home,
}

impl BotAccessAlwaysReason {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::Overlaps => "overlaps",
            Self::Home => "home",
        }
    }
}

/// `BotAccessResolution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAccessResolution {
    /// One folder.
    Folder {
        /// Canonical root.
        root: PathBuf,
        /// Display label.
        label: String,
        /// Display place.
        place: String,
        /// Device number as a decimal string.
        device: String,
        /// Inode number as a decimal string.
        inode: String,
        /// Always behavior.
        always: BotAccessAlways,
        /// Inventory revision over overlapping approved roots.
        inventory_revision: Option<String>,
    },
    /// The whole computer.
    WholeMac,
    /// Refused.
    Refused {
        /// Reason.
        reason: RefusedReason,
    },
}

/// Why a requested target was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedReason {
    /// Not absolute.
    NotAbsolute,
    /// Too long.
    TooLong,
    /// Missing or not a directory.
    NotFound,
    /// Inside Aiden private storage.
    Private,
    /// The filesystem root.
    FilesystemRoot,
}

impl RefusedReason {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotAbsolute => "not_absolute",
            Self::TooLong => "too_long",
            Self::NotFound => "not_found",
            Self::Private => "private",
            Self::FilesystemRoot => "filesystem_root",
        }
    }
}

/// Stat information the resolver needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotAccessStat {
    /// Device id.
    pub dev: u64,
    /// Inode.
    pub ino: u64,
    /// Whether the target is a directory.
    pub is_directory: bool,
}

/// Filesystem seam for target resolution (`deps.filesystem`).
#[async_trait]
pub trait BotAccessFilesystem: Send + Sync {
    /// `realpath(path)`.
    async fn realpath(&self, path: &Path) -> Result<PathBuf, std::io::Error>;
    /// `stat(path, { bigint: true })`.
    async fn stat(&self, path: &Path) -> Result<BotAccessStat, std::io::Error>;
}

/// The real local filesystem.
pub struct RealBotAccessFilesystem;

#[async_trait]
impl BotAccessFilesystem for RealBotAccessFilesystem {
    async fn realpath(&self, path: &Path) -> Result<PathBuf, std::io::Error> {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || std::fs::canonicalize(path))
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?
    }

    async fn stat(&self, path: &Path) -> Result<BotAccessStat, std::io::Error> {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::MetadataExt;
            let metadata = std::fs::metadata(path)?;
            Ok(BotAccessStat { dev: metadata.dev(), ino: metadata.ino(), is_directory: metadata.is_dir() })
        })
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?
    }
}

/// `BotAccessTargetDeps`.
#[derive(Clone)]
pub struct BotAccessTargetDeps {
    /// Home directory (`~`).
    pub home_directory: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Private roots.
    pub private_roots: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    /// Approved roots.
    pub approved_roots: Arc<dyn Fn() -> BotResult<Vec<ApprovedRoot>> + Send + Sync>,
    /// Optional filesystem seam.
    pub filesystem: Option<Arc<dyn BotAccessFilesystem>>,
}

impl BotAccessTargetDeps {
    /// Build deps from closures, using the real filesystem.
    pub fn new(
        home_directory: impl Fn() -> PathBuf + Send + Sync + 'static,
        private_roots: impl Fn() -> Vec<PathBuf> + Send + Sync + 'static,
        approved_roots: impl Fn() -> BotResult<Vec<ApprovedRoot>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            home_directory: Arc::new(home_directory),
            private_roots: Arc::new(private_roots),
            approved_roots: Arc::new(approved_roots),
            filesystem: None,
        }
    }

    /// Use an explicit filesystem seam.
    pub fn with_filesystem(mut self, filesystem: Arc<dyn BotAccessFilesystem>) -> Self {
        self.filesystem = Some(filesystem);
        self
    }
}

/// A lexically resolved absolute path (`path.resolve`).
pub fn resolve_lexically(path: &Path) -> PathBuf {
    aiden_fs::private::resolve_lexically(path, Path::new("/"))
}

fn current_dir_absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        resolve_lexically(path)
    } else {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        resolve_lexically(&base.join(path))
    }
}

type AccessInventoryRoot = ApprovedRoot;

/// `botAccessRootInventoryRevision`.
pub fn bot_access_root_inventory_revision(roots: &[AccessInventoryRoot], target_root: &str) -> String {
    let target = Path::new(target_root);
    let mut related: Vec<Value> = roots
        .iter()
        .filter(|root| {
            let folder = Path::new(&root.folder_path);
            is_path_inside(folder, target) || is_path_inside(target, folder)
        })
        .map(|root| {
            json!([
                root.id,
                root.folder_path,
                root.device.clone().map_or(Value::Null, Value::String),
                root.inode.clone().map_or(Value::Null, Value::String),
            ])
        })
        .collect();
    related.sort_by(|a, b| {
        let left = a.get(0).and_then(Value::as_str).unwrap_or("");
        let right = b.get(0).and_then(Value::as_str).unwrap_or("");
        left.cmp(right)
    });
    let payload = json!([target_root, related]);
    let encoded = serde_json::to_string(&payload).unwrap_or_default();
    Sha256::digest(encoded.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_missing(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(20)
}

fn path_relative(root: &Path, target: &Path) -> String {
    target.strip_prefix(root).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `resolveBotAccessTarget`.
pub async fn resolve_bot_access_target(requested: &str, deps: &BotAccessTargetDeps) -> BotResult<BotAccessResolution> {
    if requested == BOT_WHOLE_MAC_REQUEST {
        return Ok(BotAccessResolution::WholeMac);
    }
    if requested.len() > BOT_ACCESS_PATH_MAX_BYTES {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::TooLong });
    }
    let home = (deps.home_directory)();
    let expanded = if requested == "~" {
        home.clone()
    } else if let Some(rest) = requested.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(requested)
    };
    if !expanded.is_absolute() {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotAbsolute });
    }
    let filesystem: Arc<dyn BotAccessFilesystem> =
        deps.filesystem.clone().unwrap_or_else(|| Arc::new(RealBotAccessFilesystem));
    let realpath_or_lexical = |path: PathBuf| {
        let filesystem = Arc::clone(&filesystem);
        async move { filesystem.realpath(&path).await.unwrap_or_else(|_| current_dir_absolute(&path)) }
    };
    let (root, identity) = match filesystem.realpath(&expanded).await {
        Ok(mut root) => match filesystem.stat(&root).await {
            Ok(mut identity) => {
                if !identity.is_directory {
                    let parent = root.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
                    root = parent;
                    identity = filesystem.stat(&root).await.unwrap_or(identity);
                }
                if !identity.is_directory {
                    return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotFound });
                }
                (root, identity)
            }
            Err(error) if is_missing(&error) => {
                return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotFound });
            }
            Err(error) => return Err(BotError::new(error.to_string())),
        },
        Err(error) if is_missing(&error) => {
            return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotFound });
        }
        Err(error) => return Err(BotError::new(error.to_string())),
    };
    if root == Path::new("/") {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::FilesystemRoot });
    }
    let real_home = realpath_or_lexical(home.clone()).await;
    for private_root in (deps.private_roots)() {
        let canonical = realpath_or_lexical(private_root).await;
        if is_path_inside(&canonical, &root) || (root != real_home && is_path_inside(&root, &canonical)) {
            return Ok(BotAccessResolution::Refused { reason: RefusedReason::Private });
        }
    }
    let roots = (deps.approved_roots)()?;
    let mut always = BotAccessAlways::New;
    if root == real_home {
        always = BotAccessAlways::None { reason: BotAccessAlwaysReason::Home };
    } else {
        for approved in &roots {
            let canonical = realpath_or_lexical(PathBuf::from(&approved.folder_path)).await;
            if canonical == root {
                always = BotAccessAlways::Existing { root_id: approved.id.clone() };
                break;
            }
            if is_path_inside(&canonical, &root) {
                always = BotAccessAlways::None { reason: BotAccessAlwaysReason::Covered };
            } else if is_path_inside(&root, &canonical) {
                always = BotAccessAlways::None { reason: BotAccessAlwaysReason::Overlaps };
            }
        }
    }
    let root_string = root.to_string_lossy().into_owned();
    let display_path = if is_path_inside(&real_home, &root) {
        if root == real_home { "~".to_owned() } else { format!("~/{}", path_relative(&real_home, &root)) }
    } else {
        root_string.clone()
    };
    let basename = root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let label_clean = without_bot_handoff_controls(&basename);
    let label_trimmed = label_clean.trim();
    let label_source = if label_trimmed.is_empty() { "folder" } else { label_trimmed };
    let label: String = label_source.chars().take(BOT_ACCESS_LABEL_MAX_CHARS).collect();
    let place: String = without_bot_handoff_controls(&display_path).chars().take(BOT_ACCESS_PLACE_MAX_CHARS).collect();
    let inventory_revision = bot_access_root_inventory_revision(&roots, &root_string);
    Ok(BotAccessResolution::Folder {
        root,
        label,
        place,
        device: identity.dev.to_string(),
        inode: identity.ino.to_string(),
        always,
        inventory_revision: Some(inventory_revision),
    })
}

/// `coveredByBotLocations`.
pub fn covered_by_bot_locations(
    root: &Path,
    locations: &[BotFileToolLocation],
    required_access: BotFileToolAccess,
) -> bool {
    locations.iter().any(|location| {
        (required_access == BotFileToolAccess::Read || location.access != Some(BotFileToolAccess::Read))
            && is_path_inside(&location.root, root)
    })
}

/// A bare file location for coverage checks (`{ root }` in the TS tests).
pub fn location(root: impl Into<PathBuf>) -> BotFileToolLocation {
    BotFileToolLocation {
        id: "loc".to_owned(),
        label: "Location".to_owned(),
        root: root.into(),
        expected_identity: None,
        access: None,
    }
}

/// Path components helper used by tests: ensure a relative path never counts as absolute.
pub fn has_parent_component(path: &Path) -> bool {
    path.components().any(|component| matches!(component, Component::ParentDir))
}
