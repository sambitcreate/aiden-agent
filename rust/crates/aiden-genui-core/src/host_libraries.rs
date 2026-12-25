//! Host visualization library lookup (`main/services/generative-ui-host-libraries.ts`).

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use crate::generative_ui::{GENERATIVE_UI_HOST_LIBS, GENERATIVE_UI_KIT_LIB, GENERATIVE_UI_VENDORED_LIBS};
use crate::kit::generative_ui_kit_css;

/// A host library payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLibraryPayload {
    /// Raw file bytes.
    pub bytes: Vec<u8>,
    /// MIME type with charset.
    pub mime_type: &'static str,
}

fn vendored_filename(name: &str) -> Option<&'static str> {
    match name {
        "chart.js" => Some("chart.umd.min.js"),
        "plotly.js" => Some("plotly.min.js"),
        "katex.js" => Some("katex.min.js"),
        "katex.css" => Some("katex.min.css"),
        _ => None,
    }
}

/// Where the vendored generative-UI libraries are: with the installed program (`generative-ui/` beside
/// it as in the npm package, or among an app's resources), else this repository's
/// `resources/generative-ui`.
pub fn generative_ui_library_directory() -> PathBuf {
    let program = std::env::current_exe().ok();
    program
        .and_then(|program| installed_library_directory(program.parent()?))
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/generative-ui"))
}

fn installed_library_directory(program_folder: &Path) -> Option<PathBuf> {
    let places = ["generative-ui", "resources/generative-ui", "../Resources/generative-ui"];
    places.iter().map(|place| program_folder.join(place)).find(|place| place.is_dir())
}

/// `generativeUiLibraryPath` against the default directory.
pub fn generative_ui_library_path(name: &str) -> Option<PathBuf> {
    generative_ui_library_path_in(&generative_ui_library_directory(), name)
}

/// `generativeUiLibraryPath` against a caller-supplied directory.
pub fn generative_ui_library_path_in(directory: &Path, name: &str) -> Option<PathBuf> {
    vendored_filename(name).map(|file| directory.join(file))
}

/// `loadGenerativeUiHostLibraries` from a directory.
pub fn load_generative_ui_host_libraries_in(directory: &Path) -> Result<IndexMap<String, String>, String> {
    let mut libraries = IndexMap::new();
    for name in GENERATIVE_UI_VENDORED_LIBS {
        let Some(path) = generative_ui_library_path_in(directory, name) else { continue };
        let source = std::fs::read_to_string(&path).map_err(|_| {
            format!(
                "Host visualization library {name} is missing. Reinstall Aiden or run npm run generative-ui:vendor."
            )
        })?;
        if source.is_empty() {
            return Err(format!("Host visualization library {name} is empty."));
        }
        libraries.insert(name.to_owned(), source);
    }
    Ok(libraries)
}

/// `readGenerativeUiHostLibrary` using the default library directory.
pub fn read_generative_ui_host_library(name: &str) -> Option<HostLibraryPayload> {
    read_generative_ui_host_library_in(&generative_ui_library_directory(), name)
}

/// `readGenerativeUiHostLibrary` using a caller-supplied directory.
pub fn read_generative_ui_host_library_in(directory: &Path, name: &str) -> Option<HostLibraryPayload> {
    let allowed = GENERATIVE_UI_HOST_LIBS.iter().copied().find(|item| *item == name)?;
    if allowed == GENERATIVE_UI_KIT_LIB {
        return Some(HostLibraryPayload {
            bytes: generative_ui_kit_css().as_bytes().to_vec(),
            mime_type: "text/css; charset=utf-8",
        });
    }
    let path = generative_ui_library_path_in(directory, allowed)?;
    let bytes = std::fs::read(path).ok()?;
    let mime_type =
        if allowed.ends_with(".css") { "text/css; charset=utf-8" } else { "text/javascript; charset=utf-8" };
    Some(HostLibraryPayload { bytes, mime_type })
}
