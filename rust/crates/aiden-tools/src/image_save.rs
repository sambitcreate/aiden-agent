//! Ports main/services/image-save-path.ts (`checkImageSavePath`), the approval wording of
//! `describeImageSave` in main/services/pi-model-tools.ts, and `isImageAspectRatio` from
//! renderer/shared/image-generation/aspect-ratio.ts.
//!
//! Only what the approval summary needs; generating and saving images is v0.2.

use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;

/// `IMAGE_ASPECT_RATIOS`.
pub const IMAGE_ASPECT_RATIOS: [&str; 7] = ["1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3"];

/// `isImageAspectRatio`.
pub fn is_image_aspect_ratio(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|ratio| IMAGE_ASPECT_RATIOS.contains(&ratio))
}

const INSIDE_MESSAGE: &str = "savePath must be a path inside the workspace folder, such as design/assets/hero.png.";

// `SAVE_PATH_HIDDEN_CHARACTER`. Rust strings hold no lone surrogates, so `\p{Cs}` never matches.
static HIDDEN_CHARACTER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"[\p{Cc}\p{Cf}\p{Co}\p{Cn}\p{Default_Ignorable_Code_Point}\x{2028}\x{2029}\x{2800}\x{fffc}]|[\p{Zs}&&[^ ]]",
    )
    .ok()
});

// `EMOJI_SEQUENCE`: joined emoji, or one pictograph with its skin tone or presentation selector.
static EMOJI_SEQUENCE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let pictograph = r"[\p{Extended_Pictographic}&&\P{Cn}]";
    let joinable = format!(
        r"(?:\p{{Emoji_Presentation}}[\p{{Emoji_Modifier}}\x{{fe0f}}]?|{pictograph}[\p{{Emoji_Modifier}}\x{{fe0f}}])"
    );
    Regex::new(&format!(
        r"{joinable}(?:\x{{200d}}{joinable})+|{pictograph}(?:\p{{Emoji_Modifier}}|[\x{{fe0e}}\x{{fe0f}}])?"
    ))
    .ok()
});

static SAVE_PATH_EXTENSION: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)\.(png|jpe?g|gif|webp)$").ok());

/// `hasHiddenCharacter`; a matcher that failed to build refuses everything.
fn has_hidden_character(value: &str) -> bool {
    let (Some(hidden), Some(emoji)) = (HIDDEN_CHARACTER.as_ref(), EMOJI_SEQUENCE.as_ref()) else { return true };
    hidden.is_match(&emoji.replace_all(value, "e"))
}

fn extension_of(path: &str) -> Option<&str> {
    SAVE_PATH_EXTENSION.as_ref()?.find(path).map(|m| m.as_str())
}

/// `checkImageSavePath`: the normalized relative path, or the refusal.
pub fn check_image_save_path(value: &str) -> Result<String, &'static str> {
    if aiden_approvals::text::js_trim(value).is_empty() || value.len() > 512 || has_hidden_character(value) {
        return Err("Invalid savePath.");
    }
    let first = value.chars().next();
    let drive = value.len() >= 2 && value.as_bytes()[1] == b':' && value.as_bytes()[0].is_ascii_alphabetic();
    if matches!(first, Some('\\' | '/' | '~')) || drive {
        return Err(INSIDE_MESSAGE);
    }
    let segments: Vec<&str> = value.split(['\\', '/']).filter(|s| !s.is_empty() && *s != ".").collect();
    if segments.is_empty() || segments.contains(&"..") {
        return Err(INSIDE_MESSAGE);
    }
    if segments.iter().any(|s| s.ends_with(' ')) {
        return Err("savePath must not end a folder or file name with a space.");
    }
    if segments[..segments.len() - 1].iter().any(|s| s.starts_with('.')) {
        return Err("savePath must not be inside a hidden folder (one whose name starts with a dot).");
    }
    let name = segments[segments.len() - 1];
    match name.rfind('.') {
        Some(0) => return Err("savePath must name an image file (.png, .jpg, .webp or .gif)."),
        Some(_) if extension_of(name).is_none() => {
            return Err("savePath must name an image file (.png, .jpg, .webp or .gif).");
        }
        _ => {}
    }
    Ok(segments.join("/"))
}

fn quoted(text: &str) -> String {
    aiden_json::to_string(&Value::from(text))
}

/// `describeImageSave`: the one file that may be replaced, and the new files other images may become.
pub fn describe_image_save(raw: &str) -> String {
    let Ok(save_path) = check_image_save_path(raw) else {
        return format!(
            "Save the image in the workspace as {} (this path will be refused before any request).",
            quoted(raw)
        );
    };
    let asked = extension_of(&save_path).map(str::to_owned);
    let stem = match &asked {
        Some(ext) => &save_path[..save_path.len() - ext.len()],
        None => save_path.as_str(),
    };
    let Some(asked) = asked else {
        return format!(
            "Save the image in the workspace as a new file {}, with the extension of the image's type (such as {}), and a second or later image as {} and so on. None of them replaces an existing file.",
            quoted(&format!("{stem}.png")),
            quoted(&format!("{stem}.jpg")),
            quoted(&format!("{stem}-2.png")),
        );
    };
    let other = if asked.eq_ignore_ascii_case(".png") { ".jpg" } else { ".png" };
    format!(
        "Save the image in the workspace as {}, replacing any file there. An image of another type, or a second or later image, is saved only as a new file beside it (such as {} or {}) and never replaces one.",
        quoted(&save_path),
        quoted(&format!("{stem}{other}")),
        quoted(&format!("{stem}-2{asked}")),
    )
}
