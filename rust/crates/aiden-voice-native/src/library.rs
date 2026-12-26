//! Where the native speech files live: the transcribe.cpp library (`transcribeCppPackage`,
//! `TRANSCRIBE_LIBRARY`) and the bundled Silero VAD model (`vadModelPath`).
//!
//! A packaged program carries them in its resources folder (`Contents/Resources` in a macOS app, the
//! `resources` folder next to the executable elsewhere): `<package name>/<library>` and
//! `speech/silero_vad.onnx`, the same relative paths the Electron app unpacks. A development
//! build uses the repository's `node_modules` and `resources` copies, as the TS dev app does.

use std::path::{Path, PathBuf};

use aiden_voice::local_speech::transcribe_cpp::{TranscribeCppPackage, transcribe_cpp_package};

/// The repository root a development build reads native files from.
const DEV_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");

/// `process.platform` / `process.arch` for this build.
#[must_use]
pub fn host_platform() -> (&'static str, &'static str) {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        "x86" => "ia32",
        other => other,
    };
    (platform, arch)
}

/// The transcribe.cpp package for this host, if one ships.
#[must_use]
pub fn host_package() -> Option<TranscribeCppPackage> {
    let (platform, arch) = host_platform();
    transcribe_cpp_package(platform, arch)
}

/// The resources folder of a packaged program whose executable is `exe`: an app bundle's
/// `Contents/Resources`, else the `resources` folder next to the executable (the headless server
/// has no bundle on macOS either).
#[must_use]
pub fn packaged_resources(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if dir.ends_with("Contents/MacOS") { Some(dir.parent()?.join("Resources")) } else { Some(dir.join("resources")) }
}

/// The candidate locations of `package` in order: an explicit override (`TRANSCRIBE_LIBRARY`),
/// the packaged resources, then the development checkout.
#[must_use]
pub fn library_candidates(package: TranscribeCppPackage, override_path: Option<&Path>, exe: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = override_path {
        out.push(path.to_path_buf());
    }
    if let Some(resources) = packaged_resources(exe) {
        out.push(resources.join(package.name).join(package.library));
    }
    out.push(Path::new(DEV_ROOT).join("node_modules").join(package.name).join(package.library));
    out
}

/// The first existing transcribe.cpp library for this host, or `None` where no build ships or
/// none is installed.
#[must_use]
pub fn find_transcribe_library(override_path: Option<&Path>, exe: &Path) -> Option<PathBuf> {
    let package = host_package()?;
    library_candidates(package, override_path, exe).into_iter().find(|path| path.is_file())
}

/// The sherpa-onnx C API package for this host (`sherpa-onnx-<platform>-<arch>`, the platform
/// package `sherpa-onnx-node` 1.13.8 resolves) and its library file, if one ships.
#[must_use]
pub fn sherpa_package() -> Option<(String, &'static str)> {
    let (platform, arch) = host_platform();
    let library = match (platform, arch) {
        ("darwin", "arm64" | "x64") => "libsherpa-onnx-c-api.dylib",
        ("linux", "x64" | "arm64") => "libsherpa-onnx-c-api.so",
        ("win32", "x64") => "sherpa-onnx-c-api.dll",
        _ => return None,
    };
    Some((format!("sherpa-onnx-{platform}-{arch}"), library))
}

/// The candidate locations of the sherpa-onnx library in order: an explicit override
/// (`SHERPA_ONNX_LIBRARY`), the packaged resources, then the development checkout.
#[must_use]
pub fn sherpa_candidates(package: &str, library: &str, override_path: Option<&Path>, exe: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = override_path {
        out.push(path.to_path_buf());
        return out;
    }
    if let Some(resources) = packaged_resources(exe) {
        out.push(resources.join(package).join(library));
    }
    out.push(Path::new(DEV_ROOT).join("node_modules").join(package).join(library));
    out
}

/// The sherpa-onnx library the worker loads: the override when one is set (even a missing one,
/// so a test can make the engine unavailable), else the first existing copy.
#[must_use]
pub fn find_sherpa_library(override_path: Option<&Path>, exe: &Path) -> Option<PathBuf> {
    if let Some(path) = override_path {
        return Some(path.to_path_buf());
    }
    let (package, library) = sherpa_package()?;
    sherpa_candidates(&package, library, None, exe).into_iter().find(|path| path.is_file())
}

/// The bundled Silero VAD model: the packaged copy, else the repository's.
#[must_use]
pub fn vad_model_path(exe: &Path) -> PathBuf {
    let packaged = packaged_resources(exe).map(|r| r.join("speech").join("silero_vad.onnx"));
    match packaged {
        Some(path) if path.is_file() => path,
        _ => Path::new(DEV_ROOT).join("resources").join("speech").join("silero_vad.onnx"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_override_comes_first_then_the_packaged_copy_then_the_checkout() {
        let package =
            TranscribeCppPackage { name: "@transcribe-cpp/darwin-arm64-metal", library: "libtranscribe.dylib" };
        let exe = Path::new("/Applications/Aiden Agent.app/Contents/MacOS/aiden-desktop");
        let candidates = library_candidates(package, Some(Path::new("/opt/lib/libtranscribe.dylib")), exe);
        assert_eq!(candidates[0], Path::new("/opt/lib/libtranscribe.dylib"));
        assert_eq!(
            candidates[1],
            Path::new(
                "/Applications/Aiden Agent.app/Contents/Resources/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib"
            )
        );
        assert!(candidates[2].ends_with("node_modules/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib"));
    }

    #[test]
    fn a_sherpa_override_wins_even_when_missing_and_the_checkout_copy_is_last() {
        let exe = Path::new("/nonexistent/bin/aiden");
        let missing = Path::new("/nonexistent/libsherpa-onnx-c-api.dylib");
        assert_eq!(find_sherpa_library(Some(missing), exe).as_deref(), Some(missing));
        let candidates = sherpa_candidates("sherpa-onnx-darwin-arm64", "libsherpa-onnx-c-api.dylib", None, exe);
        assert!(
            candidates.last().unwrap().ends_with("node_modules/sherpa-onnx-darwin-arm64/libsherpa-onnx-c-api.dylib")
        );
    }

    #[test]
    fn a_program_outside_a_bundle_keeps_its_resources_next_to_it() {
        assert_eq!(
            packaged_resources(Path::new("/opt/aiden/aiden-server")).unwrap(),
            Path::new("/opt/aiden/resources")
        );
    }

    #[test]
    fn the_checkout_carries_the_bundled_vad_model() {
        assert!(vad_model_path(Path::new("/nonexistent/bin/aiden")).is_file());
    }
}
