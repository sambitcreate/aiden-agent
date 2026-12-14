//! Pinned CUA-S1-FORMS Core ML artifact manifest (`main/services/form-fill/manifest.ts`).

use std::sync::LazyLock;

use regex::Regex;

/// HuggingFace repository for the pinned Core ML model.
pub const FORM_FILL_MODEL_REPO: &str = "FluidInference/cua-s1-forms-coreml";
/// Immutable commit SHA revision.
pub const FORM_FILL_MODEL_REVISION: &str = "ca2113d260559ee5d2d6463900e39916936aca65";
/// Package directory name inside the install root.
pub const FORM_FILL_MODEL_PACKAGE_DIR: &str = "cua_s1_forms_fp16_options32.mlpackage";

/// One pinned file inside the Form Fill model artifact (`FormFillArtifactFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillArtifactFile {
    /// Repository-relative path and package-relative install path.
    pub path: String,
    /// Expected SHA-256 hex digest.
    pub sha256: String,
    /// Expected byte length.
    pub bytes: u64,
}

/// Pinned artifact files (`FORM_FILL_ARTIFACT_FILES`).
#[must_use]
pub fn form_fill_artifact_files() -> Vec<FormFillArtifactFile> {
    vec![
        FormFillArtifactFile {
            path: format!("{FORM_FILL_MODEL_PACKAGE_DIR}/Data/com.apple.CoreML/model.mlmodel"),
            sha256: "70485fc18cbb21785df833cbddddc0b5b59acb00d22394b76e55307e2c135dd0".to_owned(),
            bytes: 63_826,
        },
        FormFillArtifactFile {
            path: format!("{FORM_FILL_MODEL_PACKAGE_DIR}/Data/com.apple.CoreML/weights/weight.bin"),
            sha256: "4da9259f798e44f5a1b50769ee1916fd3747c4d723dd9997b516c7fe238c7895".to_owned(),
            bytes: 1_446_720,
        },
        FormFillArtifactFile {
            path: format!("{FORM_FILL_MODEL_PACKAGE_DIR}/Manifest.json"),
            sha256: "2bc0f5f62337b27fb6b0ecde248f1e3dc269e1ba4b65516aaeede2a60e293dcc".to_owned(),
            bytes: 617,
        },
        FormFillArtifactFile {
            path: "LICENSE".to_owned(),
            sha256: "c0779290c1d4783169aa3dbfb55feb505e563ef8a004bbf55298ceffcfbda8d9".to_owned(),
            bytes: 1_069,
        },
        FormFillArtifactFile {
            path: "NOTICES.md".to_owned(),
            sha256: "027c72741eaa695e60d7b6cebd3666372c81d443a96b673b72a897cf432ddfd0".to_owned(),
            bytes: 1_034,
        },
        FormFillArtifactFile {
            path: "UPSTREAM-THIRD-PARTY-NOTICES.md".to_owned(),
            sha256: "4091e69b45c8cc97e30a066fbbd56148dbef66ab716432c048d2333c9c464213".to_owned(),
            bytes: 2_284,
        },
    ]
}

/// Defense-in-depth total byte cap (16 MiB).
pub const FORM_FILL_MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Defense-in-depth single-file byte cap (8 MiB).
pub const FORM_FILL_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Defense-in-depth entry count cap.
pub const FORM_FILL_MAX_FILE_COUNT: usize = 64;

/// Resolves the pinned download URL for `file_path`.
#[must_use]
pub fn form_fill_artifact_url(file_path: &str) -> String {
    format!("https://huggingface.co/{FORM_FILL_MODEL_REPO}/resolve/{FORM_FILL_MODEL_REVISION}/{file_path}")
}

static SAFE_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._/-]*$").unwrap_or_else(|e| panic!("valid regex: {e}")));

/// Returns whether `file_path` is a safe path present in `files` (`isAllowedArtifactPath`).
#[must_use]
pub fn is_allowed_artifact_path(file_path: &str, files: &[FormFillArtifactFile]) -> bool {
    if !SAFE_PATH.is_match(file_path) || file_path.contains("..") || file_path.contains("//") {
        return false;
    }
    files.iter().any(|f| f.path == file_path)
}
