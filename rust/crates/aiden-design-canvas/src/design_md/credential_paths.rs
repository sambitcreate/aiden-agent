//! The workspace credential policy applied to a `DESIGN.md`'s real target
//! (`main/services/design-canvas/design-md/credential-paths.ts`).

use std::path::Path;

use aiden_tools::coding::is_environment_secret_path;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};

/// True when `real_path` (inside `real_root`) is a file the credential policy protects.
pub fn is_credential_target(real_root: &Path, real_path: &Path) -> bool {
    let relative = match real_path.strip_prefix(real_root) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => real_path.to_string_lossy().replace('\\', "/"),
    };
    is_protected_credential_path(&relative, ProtectedPathFinalKind::File) || is_environment_secret_path(&relative)
}
