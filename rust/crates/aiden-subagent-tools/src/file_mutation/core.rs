//! Immutable file-mutation preparation and workspace-root pinning
//! (1:1 port of `main/services/subagents/subagent-file-mutation-core.ts`).

use std::path::Path;
use std::sync::Arc;

use aiden_subagents::safe_text::is_safe_subagent_identifier;
use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const MAX_SUBAGENT_FILE_CONTENT_BYTES: usize = 200_000;
pub const MAX_SUBAGENT_FILE_PATH_BYTES: usize = 4_096;
pub const MAX_SUBAGENT_FILE_PATH_COMPONENTS: usize = 64;
pub const MAX_SUBAGENT_FILE_COMPONENT_BYTES: usize = 255;
pub const MAX_SUBAGENT_FILE_LINES: usize = 50_000;

const RESERVED_COMPONENT_PREFIX: &str = ".aiden-subagent-file-";

/// Expected revision of a workspace file (`"absent"` or a 64-char lowercase hex SHA-256).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SubagentFileExpectedRevision {
    Absent,
    Sha256(String),
}

impl SubagentFileExpectedRevision {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Absent => "absent",
            Self::Sha256(hex) => hex.as_str(),
        }
    }

    pub fn parse(value: &str) -> Result<Self, SubagentFilePreparationError> {
        if value == "absent" {
            Ok(Self::Absent)
        } else if is_sha256_hex(value) {
            Ok(Self::Sha256(value.to_owned()))
        } else {
            Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentFileMutationOperation {
    Write,
    Edit,
}

impl SubagentFileMutationOperation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Edit => "edit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWorkspaceRootIdentity {
    pub canonical_path: String,
    pub device: String,
    pub inode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentFilePostimage {
    pub content: String,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedSubagentFileMutation {
    pub version: u8,
    pub effect_id: String,
    pub effect_digest: String,
    pub operation: SubagentFileMutationOperation,
    pub workspace_root: SubagentWorkspaceRootIdentity,
    pub relative_path: String,
    pub expected_revision: String,
    pub postimage: SubagentFilePostimage,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentFileInspection {
    pub version: u8,
    pub effect_id: String,
    pub workspace_root: SubagentWorkspaceRootIdentity,
    pub relative_path: String,
    pub expected_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_content: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentFilePreparationFailure {
    Conflict,
    InvalidInput,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SubagentFilePreparationError {
    pub failure: SubagentFilePreparationFailure,
    pub message: String,
}

impl SubagentFilePreparationError {
    pub fn new(failure: SubagentFilePreparationFailure) -> Self {
        let message = match failure {
            SubagentFilePreparationFailure::Conflict => "The workspace file changed and was preserved.",
            SubagentFilePreparationFailure::Cancelled => "The workspace file operation was cancelled.",
            SubagentFilePreparationFailure::InvalidInput => "The workspace file operation request is invalid.",
        };
        Self { failure, message: message.to_owned() }
    }
}

pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        write!(&mut out, "{b:02x}").ok();
    }
    out
}

pub fn sha256_hex(content: &str) -> String {
    sha256_hex_bytes(content.as_bytes())
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_decimal_identity(value: &str) -> bool {
    if value == "0" {
        return true;
    }
    let bytes = value.as_bytes();
    !bytes.is_empty() && (b'1'..=b'9').contains(&bytes[0]) && bytes[1..].iter().all(u8::is_ascii_digit)
}

pub fn is_valid_effect_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn check_aborted(cancel: Option<&CancellationToken>) -> Result<(), SubagentFilePreparationError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Cancelled))
    } else {
        Ok(())
    }
}

/// Pin the canonical workspace path to an exact decimal device/inode pair (`pinSubagentWorkspaceRoot`).
pub fn pin_subagent_workspace_root(
    root: &str,
    cancel: Option<&CancellationToken>,
) -> Result<SubagentWorkspaceRootIdentity, SubagentFilePreparationError> {
    check_aborted(cancel)?;
    if !Path::new(root).is_absolute() || root.contains('\0') || root.len() > MAX_SUBAGENT_FILE_PATH_BYTES {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    }
    let canonical_first = std::fs::canonicalize(root)
        .map_err(|_| SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict))?;
    check_aborted(cancel)?;
    let meta_first = std::fs::metadata(&canonical_first)
        .map_err(|_| SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict))?;
    let canonical_second = std::fs::canonicalize(root)
        .map_err(|_| SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict))?;
    let meta_second = std::fs::metadata(&canonical_second)
        .map_err(|_| SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict))?;
    check_aborted(cancel)?;

    let (dev1, ino1) = metadata_dev_ino(&meta_first);
    let (dev2, ino2) = metadata_dev_ino(&meta_second);
    if canonical_first != canonical_second
        || !meta_first.is_dir()
        || !meta_second.is_dir()
        || dev1 != dev2
        || ino1 != ino2
    {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict));
    }
    let canonical_path = canonical_first
        .to_str()
        .ok_or_else(|| SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput))?
        .to_owned();
    Ok(SubagentWorkspaceRootIdentity { canonical_path, device: dev1.to_string(), inode: ino1.to_string() })
}

#[cfg(unix)]
fn metadata_dev_ino(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn metadata_dev_ino(_meta: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

fn has_forbidden_control(value: &str) -> bool {
    value.chars().any(|ch| {
        let cp = ch as u32;
        cp <= 0x1f || (0x7f..=0x9f).contains(&cp) || cp == 0x2028 || cp == 0x2029
    })
}

/// `canonicalSubagentFileRelativePath`.
pub fn canonical_subagent_file_relative_path(value: &str) -> Result<String, SubagentFilePreparationError> {
    let invalid = || SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput);
    if value.is_empty()
        || value.contains('\0')
        || value.contains('\\')
        || value.len() > MAX_SUBAGENT_FILE_PATH_BYTES
        || value.starts_with('/')
        || has_forbidden_control(value)
    {
        return Err(invalid());
    }
    let nfc = ComposingNormalizerBorrowed::new_nfc().normalize(value);
    if nfc != value {
        return Err(invalid());
    }
    let components: Vec<&str> = value.split('/').collect();
    if components.is_empty() || components.len() > MAX_SUBAGENT_FILE_PATH_COMPONENTS {
        return Err(invalid());
    }
    for component in &components {
        if component.is_empty()
            || *component == "."
            || *component == ".."
            || component.starts_with(RESERVED_COMPONENT_PREFIX)
            || component.len() > MAX_SUBAGENT_FILE_COMPONENT_BYTES
        {
            return Err(invalid());
        }
    }
    let normalized = components.join("/");
    if normalized != value {
        return Err(invalid());
    }
    Ok(normalized)
}

/// `canonicalSubagentFileEffectId`.
pub fn canonical_subagent_file_effect_id(value: &str) -> Result<String, SubagentFilePreparationError> {
    if !is_valid_effect_id(value) {
        return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
    }
    Ok(value.to_owned())
}

fn validate_bounded_text(value: &str) -> Result<(), SubagentFilePreparationError> {
    let invalid = || SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput);
    if value.contains('\0') || value.len() > MAX_SUBAGENT_FILE_CONTENT_BYTES {
        return Err(invalid());
    }
    // `value.split('\n')` yields N+1 parts for N newlines; TS checks `value.split("\n", MAX+1).length > MAX`.
    if value.split('\n').take(MAX_SUBAGENT_FILE_LINES + 1).count() > MAX_SUBAGENT_FILE_LINES {
        return Err(invalid());
    }
    Ok(())
}

fn validate_root_identity(root: &SubagentWorkspaceRootIdentity) -> Result<(), SubagentFilePreparationError> {
    let invalid = || SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput);
    if !Path::new(&root.canonical_path).is_absolute()
        || root.canonical_path.contains('\0')
        || root.canonical_path.len() > MAX_SUBAGENT_FILE_PATH_BYTES
        || !is_decimal_identity(&root.device)
        || !is_decimal_identity(&root.inode)
    {
        return Err(invalid());
    }
    Ok(())
}

fn update_digest_field(hasher: &mut Sha256, value: &str) {
    let bytes = value.as_bytes();
    let len = (bytes.len() as u32).to_be_bytes();
    hasher.update(len);
    hasher.update(bytes);
}

#[allow(clippy::too_many_arguments)]
fn compute_effect_digest(
    effect_id: &str,
    operation: SubagentFileMutationOperation,
    workspace_root: &SubagentWorkspaceRootIdentity,
    relative_path: &str,
    expected_revision: &str,
    content: &str,
    postimage_sha256: &str,
    postimage_bytes: usize,
) -> String {
    let mut hasher = Sha256::new();
    let bytes_str = postimage_bytes.to_string();
    for field in [
        "aiden-subagent-file-effect-v1",
        effect_id,
        operation.as_str(),
        &workspace_root.canonical_path,
        &workspace_root.device,
        &workspace_root.inode,
        relative_path,
        expected_revision,
        postimage_sha256,
        &bytes_str,
        content,
    ] {
        update_digest_field(&mut hasher, field);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        write!(&mut out, "{b:02x}").ok();
    }
    out
}

/// `assertPreparedSubagentFileMutation`.
pub fn assert_prepared_subagent_file_mutation(
    value: &PreparedSubagentFileMutation,
) -> Result<(), SubagentFilePreparationError> {
    let invalid = || SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput);
    if value.version != 1 || !is_valid_effect_id(&value.effect_id) || !is_sha256_hex(&value.effect_digest) {
        return Err(invalid());
    }
    validate_root_identity(&value.workspace_root)?;
    let relative_path = canonical_subagent_file_relative_path(&value.relative_path)?;
    let revision = SubagentFileExpectedRevision::parse(&value.expected_revision)?;
    if value.operation == SubagentFileMutationOperation::Edit && revision == SubagentFileExpectedRevision::Absent {
        return Err(invalid());
    }
    validate_bounded_text(&value.postimage.content)?;
    let sha = sha256_hex_bytes(value.postimage.content.as_bytes());
    let bytes = value.postimage.content.len();
    let expected_digest = compute_effect_digest(
        &value.effect_id,
        value.operation,
        &value.workspace_root,
        &relative_path,
        revision.as_str(),
        &value.postimage.content,
        &sha,
        bytes,
    );
    if value.postimage.sha256 != sha || value.postimage.bytes != bytes || value.effect_digest != expected_digest {
        return Err(invalid());
    }
    Ok(())
}

/// `assertSubagentFileInspection`.
pub fn assert_subagent_file_inspection(value: &SubagentFileInspection) -> Result<(), SubagentFilePreparationError> {
    let invalid = || SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput);
    if value.version != 1 || canonical_subagent_file_effect_id(&value.effect_id)? != value.effect_id {
        return Err(invalid());
    }
    validate_root_identity(&value.workspace_root)?;
    let _ = canonical_subagent_file_relative_path(&value.relative_path)?;
    let revision = SubagentFileExpectedRevision::parse(&value.expected_revision)?;
    match revision {
        SubagentFileExpectedRevision::Absent => {
            if value.current_content.is_some() {
                return Err(invalid());
            }
            Ok(())
        }
        SubagentFileExpectedRevision::Sha256(expected_sha) => {
            let Some(current) = value.current_content.as_deref() else {
                return Err(invalid());
            };
            validate_bounded_text(current)?;
            if sha256_hex_bytes(current.as_bytes()) != expected_sha {
                return Err(invalid());
            }
            Ok(())
        }
    }
}

pub type EffectIdAllocator = Arc<dyn Fn() -> String + Send + Sync>;

pub struct SubagentFileMutationPreparer {
    allocate_effect_id: EffectIdAllocator,
}

impl Default for SubagentFileMutationPreparer {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SubagentFileMutationPreparer {
    pub fn new(allocate_effect_id: Option<EffectIdAllocator>) -> Self {
        Self {
            allocate_effect_id: allocate_effect_id.unwrap_or_else(|| Arc::new(|| format!("effect-{}", Uuid::new_v4()))),
        }
    }

    pub fn create_effect_id(&self) -> Result<String, SubagentFilePreparationError> {
        // The journal refuses about one random UUID in 470 (`is_safe_subagent_identifier`); main asks
        // once and then fails the write (`subagent-file-mutation-core.ts:334`).
        let safe = (0..128).map(|_| (self.allocate_effect_id)()).find(|id| is_safe_subagent_identifier(id));
        canonical_subagent_file_effect_id(&safe.unwrap_or_default())
    }

    pub fn prepare_write(
        &self,
        inspection: &SubagentFileInspection,
        content: &str,
    ) -> Result<PreparedSubagentFileMutation, SubagentFilePreparationError> {
        self.prepare(SubagentFileMutationOperation::Write, inspection, content)
    }

    pub fn prepare_edit(
        &self,
        inspection: &SubagentFileInspection,
        old_string: &str,
        new_string: &str,
    ) -> Result<PreparedSubagentFileMutation, SubagentFilePreparationError> {
        assert_subagent_file_inspection(inspection)?;
        let Some(current) = inspection.current_content.as_deref() else {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict));
        };
        if inspection.expected_revision == "absent" {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict));
        }
        validate_bounded_text(current)?;
        validate_bounded_text(old_string)?;
        validate_bounded_text(new_string)?;
        if old_string.is_empty() {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::InvalidInput));
        }
        let Some(first) = current.find(old_string) else {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict));
        };
        // Exact match count check matching JS `indexOf(oldValue, first + 1)`:
        // checks overlapping matches too (e.g. "aa" in "aaa" has match at 0 and 1 -> conflict).
        let after_first_char = current[first..].chars().next().map_or(current.len(), |c| first + c.len_utf8());
        if after_first_char <= current.len() && current[after_first_char..].contains(old_string) {
            return Err(SubagentFilePreparationError::new(SubagentFilePreparationFailure::Conflict));
        }
        let mut updated = String::with_capacity(current.len() - old_string.len() + new_string.len());
        updated.push_str(&current[..first]);
        updated.push_str(new_string);
        updated.push_str(&current[first + old_string.len()..]);
        self.prepare(SubagentFileMutationOperation::Edit, inspection, &updated)
    }

    fn prepare(
        &self,
        operation: SubagentFileMutationOperation,
        inspection: &SubagentFileInspection,
        content: &str,
    ) -> Result<PreparedSubagentFileMutation, SubagentFilePreparationError> {
        assert_subagent_file_inspection(inspection)?;
        let effect_id = canonical_subagent_file_effect_id(&inspection.effect_id)?;
        validate_root_identity(&inspection.workspace_root)?;
        let relative_path = canonical_subagent_file_relative_path(&inspection.relative_path)?;
        let revision = SubagentFileExpectedRevision::parse(&inspection.expected_revision)?;
        validate_bounded_text(content)?;
        let sha = sha256_hex_bytes(content.as_bytes());
        let bytes = content.len();
        let digest = compute_effect_digest(
            &effect_id,
            operation,
            &inspection.workspace_root,
            &relative_path,
            revision.as_str(),
            content,
            &sha,
            bytes,
        );
        Ok(PreparedSubagentFileMutation {
            version: 1,
            effect_id,
            effect_digest: digest,
            operation,
            workspace_root: inspection.workspace_root.clone(),
            relative_path,
            expected_revision: revision.as_str().to_owned(),
            postimage: SubagentFilePostimage { content: content.to_owned(), sha256: sha, bytes },
        })
    }
}
