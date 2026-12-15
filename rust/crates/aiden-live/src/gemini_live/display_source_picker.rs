//! Ported from main/services/gemini-live/display-source-picker.test.ts (implementation: `main/services/gemini-live/display-source-picker.ts`)

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

/// How Live's screen share picks a source on Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDisplayPickerMode {
    /// Wayland desktop portal.
    Portal,
    /// Aiden's own list (X11).
    List,
}

fn is_wayland_session(env: &HashMap<String, String>) -> bool {
    if env.get("XDG_SESSION_TYPE").is_some_and(|value| value.trim().to_lowercase() == "wayland") {
        return true;
    }
    env.get("WAYLAND_DISPLAY").is_some_and(|value| !value.trim().is_empty())
}

/// Picker mode from environment and optional ozone platform override.
pub fn live_display_picker_mode(
    env: &HashMap<String, String>,
    ozone_platform_override: Option<&str>,
) -> LiveDisplayPickerMode {
    if ozone_platform_override.is_some_and(|value| value.trim().to_lowercase() == "x11") {
        return LiveDisplayPickerMode::List;
    }
    if is_wayland_session(env) { LiveDisplayPickerMode::Portal } else { LiveDisplayPickerMode::List }
}

/// Cap of sources listed.
pub const LIVE_DISPLAY_SOURCE_LIMIT: usize = 24;
const MAX_NAME_LENGTH: usize = 120;
const MAX_THUMBNAIL_CHARS: usize = 400_000;

/// Whether a value is a valid display source id.
pub fn is_live_display_source_id(value: &str) -> bool {
    let mut parts = value.split(':');
    let Some(kind) = parts.next() else { return false };
    if kind != "screen" && kind != "window" {
        return false;
    }
    let Some(first) = parts.next() else { return false };
    let Some(second) = parts.next() else { return false };
    if parts.next().is_some() {
        return false;
    }
    let valid_part = |s: &str| {
        (1..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    valid_part(first) && valid_part(second)
}

/// One source as Electron's desktopCapturer returns it.
#[derive(Clone, Debug, Default)]
pub struct LiveDisplayCapturerSource {
    /// Electron source id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Base64 thumbnail data URL, empty when none.
    pub thumbnail: String,
}

/// One source summarized for Aiden's picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveDisplaySourceSummary {
    /// Source id.
    pub id: String,
    /// Name.
    pub name: String,
    /// `screen` or `window`.
    pub kind: String,
    /// Thumbnail data URL.
    pub thumbnail: String,
}

/// Options Electron receives when capturing sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveDisplaySourcesOptions {
    /// Types requested.
    pub types: Vec<String>,
    /// Thumbnail width.
    pub thumbnail_width: u32,
    /// Thumbnail height.
    pub thumbnail_height: u32,
    /// Window icons flag.
    pub fetch_window_icons: bool,
}

/// Electron's desktopCapturer seam.
pub trait LiveDisplayCapturer {
    /// Lists sources (async).
    fn get_sources<'a>(
        &'a self,
        options: LiveDisplaySourcesOptions,
    ) -> Pin<Box<dyn Future<Output = Vec<LiveDisplayCapturerSource>> + Send + 'a>>;
}

fn kind_of(id: &str) -> &'static str {
    if id.starts_with("screen:") { "screen" } else { "window" }
}

fn clip_utf16(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > max {
            break;
        }
        out.push(ch);
        used += len;
    }
    out
}

fn summary(source: &LiveDisplayCapturerSource, index: usize) -> LiveDisplaySourceSummary {
    let kind = kind_of(&source.id);
    let trimmed = source.name.trim();
    let name = if trimmed.is_empty() {
        if kind == "screen" { format!("Screen {}", index + 1) } else { "Untitled window".to_owned() }
    } else {
        clip_utf16(trimmed, MAX_NAME_LENGTH)
    };
    let thumbnail = if source.thumbnail.is_empty() || source.thumbnail.len() > MAX_THUMBNAIL_CHARS {
        String::new()
    } else {
        source.thumbnail.clone()
    };
    LiveDisplaySourceSummary { id: source.id.clone(), name, kind: kind.to_owned(), thumbnail }
}

/// Lists screens first, then windows, for Aiden's own picker.
pub async fn list_live_display_sources(capturer: &dyn LiveDisplayCapturer) -> Vec<LiveDisplaySourceSummary> {
    let sources = capturer
        .get_sources(LiveDisplaySourcesOptions {
            types: vec!["screen".to_owned(), "window".to_owned()],
            thumbnail_width: 320,
            thumbnail_height: 200,
            fetch_window_icons: false,
        })
        .await;
    let valid: Vec<&LiveDisplayCapturerSource> =
        sources.iter().filter(|source| is_live_display_source_id(&source.id)).collect();
    let screens: Vec<&LiveDisplayCapturerSource> =
        valid.iter().copied().filter(|source| kind_of(&source.id) == "screen").collect();
    let windows: Vec<&LiveDisplayCapturerSource> =
        valid.iter().copied().filter(|source| kind_of(&source.id) == "window").collect();
    screens
        .into_iter()
        .chain(windows)
        .take(LIVE_DISPLAY_SOURCE_LIMIT)
        .enumerate()
        .map(|(index, source)| summary(source, index))
        .collect()
}

/// The source for an admitted capture request.
pub async fn resolve_live_display_source(
    capturer: &dyn LiveDisplayCapturer,
    mode: LiveDisplayPickerMode,
    source_id: Option<&str>,
) -> Option<LiveDisplayCapturerSource> {
    if source_id.is_none() && mode != LiveDisplayPickerMode::Portal {
        return None;
    }
    let sources = capturer
        .get_sources(LiveDisplaySourcesOptions {
            types: vec!["screen".to_owned(), "window".to_owned()],
            thumbnail_width: 0,
            thumbnail_height: 0,
            fetch_window_icons: false,
        })
        .await;
    match source_id {
        Some(id) => sources.into_iter().find(|source| source.id == id),
        None => sources.into_iter().next(),
    }
}
