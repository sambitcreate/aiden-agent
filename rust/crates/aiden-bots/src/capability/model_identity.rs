//! How a model that its server names by a path (`/models/llama`) is written in the Bots' saved access.
//! Electron reads no saved access that holds a path (`bot-capability-bindings.ts:291-304`), so the name
//! gets a mark in front: Electron then finds no such model, and only that Bot has to choose one there.

use serde::{Deserialize as _, Deserializer, Serializer};

const MARK: &str = "path:";

/// Whether `text` reads as a place on a disk.
pub(super) fn is_path(text: &str) -> bool {
    let is_drive = matches!(text.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    text.starts_with("~/")
        || text.starts_with('/')
        || is_drive
        || text.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("file://"))
}

/// The model's name of what was saved.
pub(super) fn named(saved: String) -> String {
    match saved.strip_prefix(MARK) {
        Some(path) if is_path(path) => path.to_owned(),
        _ => saved,
    }
}

pub(super) fn write<S: Serializer>(name: &str, serializer: S) -> Result<S::Ok, S::Error> {
    if is_path(name) { serializer.collect_str(&format_args!("{MARK}{name}")) } else { serializer.serialize_str(name) }
}

pub(super) fn read<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    String::deserialize(deserializer).map(named)
}
