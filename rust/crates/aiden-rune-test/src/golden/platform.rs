//! Which platform's captured references a golden run compares against (plan 5.7, 7.3 item 7).
//!
//! macOS references are the default and live in `rust/parity/reference/<shard>/<story>/<variant>`.
//! Linux references come from Linux Chromium with the container's pinned test font and live beside
//! them in `.../linux-<variant>/` (only `rects.json` and `reference.png`; the React `tree.json` is
//! platform-independent). A Linux run is opt-in through `AIDEN_GOLDEN_PLATFORM=linux` because the
//! references exist only for the captured stories and the runner needs a software Vulkan device
//! (lavapipe) to render them.

use std::path::{Path, PathBuf};

use aiden_core::EnvSnapshot;

/// The platform whose references this run compares against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoldenPlatform {
    /// macOS Electron references (`<variant>/`).
    MacOs,
    /// Linux Chromium references (`linux-<variant>/`).
    Linux,
    /// Any other host: tree goldens only.
    Other,
}

/// The environment variable that selects a platform reference set.
pub const PLATFORM_ENV: &str = "AIDEN_GOLDEN_PLATFORM";

/// The platform from an explicit override and the host's target OS (pure, so it is testable
/// without process environment).
#[must_use]
pub fn platform_for(target_os: &str, override_value: Option<&str>) -> GoldenPlatform {
    match override_value {
        Some("linux") => GoldenPlatform::Linux,
        Some("macos") => GoldenPlatform::MacOs,
        Some(_) | None => match target_os {
            "macos" => GoldenPlatform::MacOs,
            "linux" => GoldenPlatform::Linux,
            _ => GoldenPlatform::Other,
        },
    }
}

/// The platform this process runs as. Linux is explicit: `AIDEN_GOLDEN_PLATFORM=linux` (the
/// `rust/tools/linux` recipe sets it) turns pixel and rect goldens on; without it a Linux host
/// still runs the tree goldens but prints one skip line for pixels and rects.
#[must_use]
pub fn platform() -> GoldenPlatform {
    platform_for(std::env::consts::OS, EnvSnapshot::capture([PLATFORM_ENV]).get(PLATFORM_ENV))
}

/// Whether pixel and rect goldens run here: macOS by default, Linux only when its references are
/// selected explicitly, and never under `RUNE_ALLOW_NO_GPU=1`.
#[must_use]
pub fn pixels_enabled() -> bool {
    if EnvSnapshot::capture(["RUNE_ALLOW_NO_GPU"]).get("RUNE_ALLOW_NO_GPU").is_some() {
        return false;
    }
    match platform() {
        GoldenPlatform::MacOs => cfg!(target_os = "macos"),
        GoldenPlatform::Linux => cfg!(target_os = "linux"),
        GoldenPlatform::Other => false,
    }
}

/// Where a story's rect and pixel reference lives for `variant` on `platform`.
#[must_use]
pub fn reference_variant(platform: GoldenPlatform, variant: &str) -> String {
    match platform {
        GoldenPlatform::Linux => format!("linux-{variant}"),
        GoldenPlatform::MacOs | GoldenPlatform::Other => variant.to_owned(),
    }
}

/// [`reference_variant`] under `base` (the story's reference directory).
#[must_use]
pub fn variant_dir(platform: GoldenPlatform, base: &Path, variant: &str) -> PathBuf {
    base.join(reference_variant(platform, variant))
}

/// The pinned test font of a golden run: registered into Rune before the first frame so text is
/// shaped with the same face the reference capture used.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinnedFonts {
    /// Sans (UI) font file.
    pub sans: Option<PathBuf>,
    /// Mono (code) font file; defaults to `sans`.
    pub mono: Option<PathBuf>,
    /// Every face of the pinned families (bold, italic, ...), registered beside `sans` and
    /// `mono` so a weight or style resolves to the same file the reference used.
    pub faces: Vec<PathBuf>,
}

/// The pinned fonts an environment selects (`AIDEN_GOLDEN_FONT`, `AIDEN_GOLDEN_FONT_MONO` and the
/// `:`-separated `AIDEN_GOLDEN_FONT_FACES`); empty means the host's system fonts.
#[must_use]
pub fn pinned_fonts(source: &EnvSnapshot) -> PinnedFonts {
    let file = |name: &str| source.non_empty(name).map(PathBuf::from);
    let sans = file("AIDEN_GOLDEN_FONT");
    let mono = file("AIDEN_GOLDEN_FONT_MONO").or_else(|| sans.clone());
    let faces = source
        .non_empty("AIDEN_GOLDEN_FONT_FACES")
        .map(|list| list.split(':').filter(|path| !path.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default();
    PinnedFonts { sans, mono, faces }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_references_are_opt_in_and_keep_the_macos_directory_untouched() {
        assert_eq!(platform_for("macos", None), GoldenPlatform::MacOs);
        assert_eq!(platform_for("linux", None), GoldenPlatform::Linux);
        assert_eq!(platform_for("windows", None), GoldenPlatform::Other);
        assert_eq!(platform_for("linux", Some("macos")), GoldenPlatform::MacOs);
        assert_eq!(platform_for("macos", Some("linux")), GoldenPlatform::Linux);
        assert_eq!(platform_for("linux", Some("bogus")), GoldenPlatform::Linux);
        assert_eq!(reference_variant(GoldenPlatform::MacOs, "aiden-light-14"), "aiden-light-14");
        assert_eq!(reference_variant(GoldenPlatform::Linux, "aiden-light-14"), "linux-aiden-light-14");
        let base = Path::new("/refs/desktop/a11y");
        assert_eq!(
            variant_dir(GoldenPlatform::Linux, base, "aiden-dark-14"),
            Path::new("/refs/desktop/a11y/linux-aiden-dark-14")
        );
    }

    #[test]
    fn pinned_fonts_fall_back_to_the_sans_face_for_code() {
        let empty = EnvSnapshot::empty();
        assert_eq!(pinned_fonts(&empty), PinnedFonts::default());
        let sans_only = EnvSnapshot::from_pairs([("AIDEN_GOLDEN_FONT", "/fonts/ui.ttf")]);
        assert_eq!(pinned_fonts(&sans_only).sans, Some(PathBuf::from("/fonts/ui.ttf")));
        assert_eq!(pinned_fonts(&sans_only).mono, Some(PathBuf::from("/fonts/ui.ttf")));
        let both = EnvSnapshot::from_pairs([
            ("AIDEN_GOLDEN_FONT", "/fonts/ui.ttf"),
            ("AIDEN_GOLDEN_FONT_MONO", "/fonts/code.ttf"),
            ("AIDEN_GOLDEN_FONT_EMPTY", ""),
        ]);
        assert_eq!(pinned_fonts(&both).mono, Some(PathBuf::from("/fonts/code.ttf")));
        assert!(pinned_fonts(&both).faces.is_empty());
        let faces = EnvSnapshot::from_pairs([
            ("AIDEN_GOLDEN_FONT", "/fonts/ui.ttf"),
            ("AIDEN_GOLDEN_FONT_FACES", "/fonts/ui-bold.ttf::/fonts/ui-italic.ttf"),
        ]);
        assert_eq!(
            pinned_fonts(&faces).faces,
            vec![PathBuf::from("/fonts/ui-bold.ttf"), PathBuf::from("/fonts/ui-italic.ttf")]
        );
    }
}
