//! Worktree request parameters: `main/handlers/worktree-create-params.ts` and the untrusted
//! `worktree` field of a first-message request (`renderer/shared/worktree-on-send.ts`).

use std::collections::BTreeSet;

/// `MAX_WORKSPACE_ID_CHARS` (`renderer/shared/chat-message-contract.ts`).
pub const MAX_WORKSPACE_ID_CHARS: usize = 256;
/// `MAX_WORKSPACE_ID_BYTES` (`renderer/shared/chat-message-contract.ts`).
pub const MAX_WORKSPACE_ID_BYTES: usize = 1024;
/// `MAX_WORKTREE_BRANCH_CHARS` (`main/handlers/worktree-create-params.ts`).
pub const MAX_WORKTREE_BRANCH_CHARS: usize = 100;
/// `MAX_WORKTREE_BRANCH_BYTES` (`main/handlers/worktree-create-params.ts`).
pub const MAX_WORKTREE_BRANCH_BYTES: usize = 400;
/// Longest Git ref name (`WORKTREE_REF_MAX_LENGTH`).
pub const WORKTREE_REF_MAX_LENGTH: usize = 200;

/// A parsed `worktree:create` selector pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeCreateParams {
    /// The workspace whose checkout the worktree comes from.
    pub workspace_id: String,
    /// The validated branch name.
    pub branch: String,
}

/// JavaScript `string.length`: UTF-16 code units, which is what every TS length limit counts.
pub fn js_length(value: &str) -> usize {
    value.encode_utf16().count()
}

fn bounded_string(value: Option<&str>, label: &str, max_chars: usize, max_bytes: usize) -> Result<String, String> {
    let Some(value) = value else {
        return Err(format!("Invalid {label}."));
    };
    if value.is_empty() || js_length(value) > max_chars || value.len() > max_bytes {
        return Err(format!("Invalid {label}."));
    }
    Ok(value.to_owned())
}

/// Unicode general category `Cf` (format characters), as matched by `\p{Cf}`.
fn is_format_character(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// `/[\s~^:?*\\\p{Cc}\p{Cf}]/u`: whitespace, Git's revision-syntax characters, control and format
/// characters.
fn has_forbidden_character(name: &str) -> bool {
    name.chars().any(|ch| {
        ch.is_whitespace()
            || ch.is_control()
            || is_format_character(ch)
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '\\')
    })
}

/// `parseWorktreeCreateParams(workspaceIdValue, branchValue)`.
///
/// `None` is the untrusted `undefined`; JSON values convert with
/// [`parse_worktree_create_params_value`].
pub fn parse_worktree_create_params(
    workspace_id_value: Option<&str>,
    branch_value: Option<&str>,
) -> Result<WorktreeCreateParams, String> {
    let workspace_id =
        bounded_string(workspace_id_value, "workspace identifier", MAX_WORKSPACE_ID_CHARS, MAX_WORKSPACE_ID_BYTES)?;
    let raw_branch =
        bounded_string(branch_value, "worktree branch", MAX_WORKTREE_BRANCH_CHARS, MAX_WORKTREE_BRANCH_BYTES)?;
    let branch = raw_branch.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
    if branch.is_empty()
        || branch != raw_branch
        || has_forbidden_character(branch)
        || branch.contains('[')
        || branch.contains(']')
        || branch.starts_with('/')
        || branch.starts_with('.')
        || branch.starts_with('-')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains("@{")
    {
        return Err("Invalid worktree branch.".to_owned());
    }
    Ok(WorktreeCreateParams { workspace_id, branch: branch.to_owned() })
}

/// [`parse_worktree_create_params`] over untrusted JSON values (non-strings are invalid).
pub fn parse_worktree_create_params_value(
    workspace_id: &aiden_json::Value,
    branch: &aiden_json::Value,
) -> Result<WorktreeCreateParams, String> {
    parse_worktree_create_params(workspace_id.as_str(), branch.as_str())
}

/// The untrusted `worktree` field of a first-message request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFirstMessageWorktreeRequest {
    /// The draft's workspace; the worktree comes from it.
    pub source_workspace_id: String,
    /// Local branch, remote-tracking branch, or `HEAD`.
    pub base_ref: String,
    /// Fetch the base from its upstream remote first.
    pub from_origin: bool,
    /// Explicit branch name; `None` is Auto.
    pub branch_name: Option<String>,
    /// The draft id, lowercased.
    pub idempotency_key: String,
}

const WORKSPACE_ID_PATTERN_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

/// `WORKSPACE_ID = /^[A-Za-z0-9_-]{1,128}$/`.
pub fn is_worktree_workspace_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.chars().all(|ch| WORKSPACE_ID_PATTERN_CHARS.contains(ch))
}

/// `isDraftChatId` (`renderer/shared/chat-identity.ts`): a v4 UUID in any case.
pub fn is_draft_chat_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let hex = |b: u8| b.is_ascii_hexdigit();
    let dashes = [8, 13, 18, 23];
    for (index, byte) in bytes.iter().enumerate() {
        if dashes.contains(&index) {
            if *byte != b'-' {
                return false;
            }
        } else if !hex(*byte) {
            return false;
        }
    }
    bytes[14] == b'4' && matches!(bytes[19].to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b')
}

const REQUEST_KEYS: [&str; 5] = ["sourceWorkspaceId", "baseRef", "fromOrigin", "branchName", "idempotencyKey"];

/// `parseFirstMessageWorktreeRequest(value)`: validate the untrusted `worktree` field.
pub fn parse_first_message_worktree_request(
    value: &aiden_json::Value,
) -> Result<ParsedFirstMessageWorktreeRequest, String> {
    let aiden_json::Value::Object(record) = value else {
        return Err("Invalid worktree request.".to_owned());
    };
    if record.keys().any(|key| !REQUEST_KEYS.contains(&key.as_str())) {
        return Err("Invalid worktree request fields.".to_owned());
    }
    let source_workspace_id = record
        .get("sourceWorkspaceId")
        .and_then(aiden_json::Value::as_str)
        .filter(|value| is_worktree_workspace_id(value))
        .ok_or_else(|| "Invalid worktree source workspace.".to_owned())?;
    let base_ref = record
        .get("baseRef")
        .and_then(aiden_json::Value::as_str)
        .filter(|value| *value == "HEAD" || is_valid_branch_name(value))
        .ok_or_else(|| "Choose a valid base branch for the new worktree.".to_owned())?;
    let from_origin = record
        .get("fromOrigin")
        .and_then(aiden_json::Value::as_bool)
        .ok_or_else(|| "Invalid worktree origin setting.".to_owned())?;
    // `branchName !== undefined`: an explicit `null` is not Auto, it is an invalid name.
    let branch_name = match record.get("branchName") {
        None => None,
        Some(value) => {
            let name = value.as_str().ok_or_else(|| "Enter a valid Git branch name.".to_owned())?;
            if !is_valid_branch_name(name) {
                return Err("Enter a valid Git branch name.".to_owned());
            }
            Some(name.to_owned())
        }
    };
    let idempotency_key = record
        .get("idempotencyKey")
        .and_then(aiden_json::Value::as_str)
        .filter(|value| is_draft_chat_id(value))
        .ok_or_else(|| "Invalid worktree idempotency key.".to_owned())?;
    Ok(ParsedFirstMessageWorktreeRequest {
        source_workspace_id: source_workspace_id.to_owned(),
        base_ref: base_ref.to_owned(),
        from_origin,
        branch_name,
        idempotency_key: idempotency_key.to_ascii_lowercase(),
    })
}

/// Prefix of every branch name Aiden picks automatically (`AUTO_WORKTREE_BRANCH_PREFIX`).
pub const AUTO_WORKTREE_BRANCH_PREFIX: &str = "aiden/";
/// Slug used when the first message has no usable words (`AUTO_WORKTREE_FALLBACK_SLUG`).
pub const AUTO_WORKTREE_FALLBACK_SLUG: &str = "new-chat";
/// Longest slug taken from the first message, before any `-2` suffix.
pub const AUTO_WORKTREE_SLUG_MAX_LENGTH: usize = 40;

const BRANCH_FORBIDDEN_CHARACTERS: [char; 7] = ['~', '^', ':', '?', '*', '[', '\\'];

/// `isValidBranchName(name)` (`renderer/shared/worktree-on-send.ts`): Git's branch-name rules
/// (`git check-ref-format --branch`) without running Git. The length limit counts UTF-16 code
/// units, like the TS `name.length`.
pub fn is_valid_branch_name(name: &str) -> bool {
    if name.is_empty() || js_length(name) > WORKTREE_REF_MAX_LENGTH {
        return false;
    }
    if name == "@" || name.starts_with('-') {
        return false;
    }
    if name.chars().any(|ch| (ch as u32) <= 0x20 || ch as u32 == 0x7f || BRANCH_FORBIDDEN_CHARACTERS.contains(&ch)) {
        return false;
    }
    if name.contains("..") || name.contains("@{") || name.contains("//") {
        return false;
    }
    if name.starts_with('/') || name.ends_with('/') || name.ends_with('.') {
        return false;
    }
    name.split('/')
        .all(|component| !component.is_empty() && !component.starts_with('.') && !component.ends_with(".lock"))
}

/// The ASCII letters NFKD leaves after removing combining marks (`U+0300..U+036F`) for the Latin-1
/// Supplement and Latin Extended-A letters, plus the compatibility forms that decompose to ASCII
/// (fullwidth forms, superscript digits, ordinal indicators, ligatures). Everything else that is
/// not ASCII becomes a word separator, exactly as `[^a-z0-9]+` treats it after NFKD.
fn nfkd_ascii_fold(ch: char) -> Option<&'static str> {
    const LATIN1: [&str; 64] = [
        "A", "A", "A", "A", "A", "A", "", "C", "E", "E", "E", "E", "I", "I", "I", "I", // C0-CF
        "", "N", "O", "O", "O", "O", "O", "", "", "U", "U", "U", "U", "Y", "", "", // D0-DF
        "a", "a", "a", "a", "a", "a", "", "c", "e", "e", "e", "e", "i", "i", "i", "i", // E0-EF
        "", "n", "o", "o", "o", "o", "o", "", "", "u", "u", "u", "u", "y", "", "y", // F0-FF
    ];
    const LATIN_EXT_A: [&str; 128] = [
        "A", "a", "A", "a", "A", "a", "C", "c", "C", "c", "C", "c", "C", "c", "D", "d", // 0100
        "", "", "E", "e", "E", "e", "E", "e", "E", "e", "E", "e", "G", "g", "G", "g", // 0110
        "G", "g", "G", "g", "H", "h", "", "", "I", "i", "I", "i", "I", "i", "I", "i", // 0120
        "I", "", "IJ", "ij", "J", "j", "K", "k", "", "L", "l", "L", "l", "L", "l", "L", // 0130
        "l", "", "", "N", "n", "N", "n", "N", "n", "n", "", "", "O", "o", "O", "o", // 0140
        "O", "o", "", "", "R", "r", "R", "r", "R", "r", "S", "s", "S", "s", "S", "s", // 0150
        "S", "s", "T", "t", "T", "t", "", "", "U", "u", "U", "u", "U", "u", "U", "u", // 0160
        "U", "u", "U", "u", "W", "w", "Y", "y", "Y", "Z", "z", "Z", "z", "Z", "z", "s", // 0170
    ];
    let code = ch as u32;
    let folded = match code {
        0x00AA => "a",
        0x00B2 => "2",
        0x00B3 => "3",
        0x00B9 => "1",
        0x00BA => "o",
        0x00C0..=0x00FF => LATIN1[(code - 0x00C0) as usize],
        0x0100..=0x017F => LATIN_EXT_A[(code - 0x0100) as usize],
        0xFB00 => "ff",
        0xFB01 => "fi",
        0xFB02 => "fl",
        0xFB03 => "ffi",
        0xFB04 => "ffl",
        0xFB06 => "st",
        0xFF10..=0xFF19 | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A => {
            return char::from_u32(code - 0xFEE0).and_then(|ascii| {
                const ASCII: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
                ASCII.find(ascii).map(|index| &ASCII[index..=index])
            });
        }
        _ => return None,
    };
    (!folded.is_empty()).then_some(folded)
}

/// `worktreeBranchSlug(seed, maxLength)`: `Fix the Login bug!` → `fix-the-login-bug`.
///
/// NFKD with combining marks removed, lowercased, split on `[^a-z0-9]+`; whole words up to
/// `max_length`, a first word longer than the limit is cut.
pub fn worktree_branch_slug(seed: &str, max_length: usize) -> String {
    let mut folded = String::with_capacity(seed.len());
    for ch in seed.chars() {
        if ch.is_ascii() {
            folded.push(ch.to_ascii_lowercase());
        } else if (0x0300..=0x036F).contains(&(ch as u32)) {
            // Combining diacritical marks are removed, joining the letters around them.
        } else if let Some(ascii) = nfkd_ascii_fold(ch) {
            folded.push_str(&ascii.to_ascii_lowercase());
        } else {
            folded.push(' ');
        }
    }
    let mut slug = String::new();
    for word in folded.split(|ch: char| !ch.is_ascii_lowercase() && !ch.is_ascii_digit()).filter(|w| !w.is_empty()) {
        let next_len = if slug.is_empty() { word.len() } else { slug.len() + 1 + word.len() };
        if next_len <= max_length {
            if !slug.is_empty() {
                slug.push('-');
            }
            slug.push_str(word);
            continue;
        }
        if slug.is_empty() {
            slug.push_str(&word[..max_length.min(word.len())]);
        }
        break;
    }
    if slug.is_empty() { AUTO_WORKTREE_FALLBACK_SLUG.to_owned() } else { slug }
}

/// `autoWorktreeBranchName(seed)`: the Auto branch name for a first message, before uniqueness.
pub fn auto_worktree_branch_name(seed: &str) -> String {
    format!("{AUTO_WORKTREE_BRANCH_PREFIX}{}", worktree_branch_slug(seed, AUTO_WORKTREE_SLUG_MAX_LENGTH))
}

fn branch_names_collide(left: &str, right: &str) -> bool {
    let a = left.to_lowercase();
    let b = right.to_lowercase();
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// `uniqueBranchName(name, existing, maxAttempts)`: `name`, or `name-2`, `name-3`, … — the first
/// that collides (case-insensitively, or as a folder of / under) with none of `existing`.
pub fn unique_branch_name<S: AsRef<str>>(name: &str, existing: &[S], max_attempts: usize) -> Option<String> {
    let taken: BTreeSet<&str> = existing.iter().map(AsRef::as_ref).collect();
    for attempt in 1..=max_attempts {
        let candidate = if attempt == 1 { name.to_owned() } else { format!("{name}-{attempt}") };
        if !is_valid_branch_name(&candidate) {
            return None;
        }
        if !taken.iter().any(|other| branch_names_collide(&candidate, other)) {
            return Some(candidate);
        }
    }
    None
}

/// What the branch menu knows about the repository (`DraftWorktreeRepositoryState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftWorktreeRepositoryState {
    /// Local branches.
    pub branches: Vec<String>,
    /// Remote-tracking branches.
    pub remote_branches: Vec<String>,
    /// The current branch.
    pub current: Option<String>,
    /// The repository's default branch.
    pub default_branch: Option<String>,
    /// Whether any remote is configured.
    pub has_remote: Option<bool>,
    /// No commit to start from.
    pub unborn: bool,
}

/// The remembered base and origin choice for a new worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeDefaults {
    /// The branch to start from.
    pub base_ref: String,
    /// Fetch it from origin first.
    pub from_origin: bool,
}

/// `resolveWorktreeDefaults(repository, remembered)`.
pub fn resolve_worktree_defaults(
    repository: &DraftWorktreeRepositoryState,
    remembered_base: Option<&str>,
    remembered_from_origin: Option<bool>,
) -> Option<WorktreeDefaults> {
    if repository.unborn {
        return None;
    }
    let exists = |candidate: Option<&str>| {
        candidate.is_some_and(|ref_name| {
            repository.branches.iter().any(|branch| branch == ref_name)
                || repository.remote_branches.iter().any(|branch| branch == ref_name)
        })
    };
    let base_ref = [
        remembered_base,
        repository.default_branch.as_deref(),
        repository.current.as_deref(),
        repository.branches.first().map(String::as_str),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| exists(Some(candidate)))?;
    let has_remote = repository.has_remote.unwrap_or(!repository.remote_branches.is_empty());
    Some(WorktreeDefaults {
        base_ref: base_ref.to_owned(),
        from_origin: has_remote && remembered_from_origin.unwrap_or(true),
    })
}
