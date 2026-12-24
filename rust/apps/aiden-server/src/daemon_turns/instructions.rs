//! The `AGENTS.md` files a daemon turn sends, under the limits of
//! `main/services/agents-instructions.ts`: a long file is cut at a line break, one past the reader's
//! cap is left out, and either way the turn can say so.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

use aiden_extensions::agents_instructions::{
    AGENTS_INSTRUCTION_BYTES, AGENTS_INSTRUCTION_READ_BYTES, truncate_agents_instructions,
};
use aiden_extensions::agents_instructions_notice::{
    AgentsInstructionNotice, AgentsInstructionNoticeKind, AgentsInstructionScope,
};
use sha2::{Digest, Sha256};

use super::{CanonicalDirectoryIdentity, assert_canonical_directory_identity};

const NOT_A_PLAIN_FILE: &str = "AGENTS.md must be a regular file with exactly one link, not a symbolic or hard link.";
const ROOT_CHANGED: &str = "AGENTS instruction root changed. Start a new response.";

fn fingerprint(value: &[u8]) -> String {
    Sha256::digest(value)[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Reads `<root>/AGENTS.md` strictly as a regular file with `nlink == 1` (no symlinks, no hard links),
/// within the instruction limits. Returns `Ok(None)` when `AGENTS.md` does not exist or is too large.
pub fn read_cli_agents_instructions(root: &CanonicalDirectoryIdentity) -> Result<Option<String>, String> {
    read_limited_agents_instructions(root, AgentsInstructionScope::Workspace).map(|(text, _)| text)
}

/// [`read_cli_agents_instructions`] with the notice a file over a limit gets.
pub(super) fn read_limited_agents_instructions(
    root: &CanonicalDirectoryIdentity,
    scope: AgentsInstructionScope,
) -> Result<(Option<String>, Option<AgentsInstructionNotice>), String> {
    let check_root = || assert_canonical_directory_identity(root).map_err(|_| ROOT_CHANGED.to_owned());
    check_root()?;
    let path = root.canonical_path.join("AGENTS.md");
    let link = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((None, None)),
        Err(error) => return Err(error.to_string()),
    };
    if !link.file_type().is_file() || link.nlink() != 1 {
        return Err(NOT_A_PLAIN_FILE.to_owned());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&path)
        .map_err(|_| NOT_A_PLAIN_FILE.to_owned())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    if !opened.is_file() || opened.nlink() != 1 || opened.dev() != link.dev() || opened.ino() != link.ino() {
        return Err(NOT_A_PLAIN_FILE.to_owned());
    }
    let notice = |kind, size_bytes, fingerprint| AgentsInstructionNotice {
        scope,
        kind,
        size_bytes,
        limit_bytes: AGENTS_INSTRUCTION_BYTES as u64,
        fingerprint,
    };
    let mut bytes = Vec::new();
    file.take(AGENTS_INSTRUCTION_READ_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    check_root()?;
    if bytes.len() as u64 > AGENTS_INSTRUCTION_READ_BYTES {
        let changed = fingerprint(format!("{}:{}:{}", opened.len(), opened.mtime(), opened.mtime_nsec()).as_bytes());
        return Ok((None, Some(notice(AgentsInstructionNoticeKind::Skipped, opened.len(), changed))));
    }
    let full = String::from_utf8(bytes).map_err(|e| format!("AGENTS.md is not valid UTF-8: {e}"))?;
    let used = truncate_agents_instructions(&full, AGENTS_INSTRUCTION_BYTES);
    let cut = used.len() != full.len();
    let notice =
        cut.then(|| notice(AgentsInstructionNoticeKind::Truncated, full.len() as u64, fingerprint(full.as_bytes())));
    Ok((Some(used), notice))
}
