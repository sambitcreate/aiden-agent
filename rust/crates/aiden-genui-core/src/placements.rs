//! Artifact placement ledger (`main/services/generative-ui-placements.ts`).

use std::collections::HashMap;

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

/// `HtmlArtifactLayout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HtmlArtifactLayout {
    /// Reading column width.
    #[default]
    Column,
    /// Wide breakout layout.
    Wide,
}

/// `HtmlArtifactPlacementV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlArtifactPlacementV1 {
    /// HTML artifact media id.
    pub media_id: String,
    /// Public timeline tool call id (`call-N`).
    pub tool_call_id: String,
    /// Optional `"wide"` layout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
}

impl HtmlArtifactPlacementV1 {
    /// Convert to `aiden_json::Value` in TS key order.
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("mediaId", self.media_id.as_str().into());
        obj.insert("toolCallId", self.tool_call_id.as_str().into());
        if let Some(layout) = &self.layout {
            obj.insert("layout", layout.as_str().into());
        }
        Value::Object(obj)
    }
}

/// `ChatImagePlacementV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatImagePlacementV1 {
    /// Attachment id.
    pub attachment_id: String,
    /// Public timeline tool call id (`call-N`).
    pub tool_call_id: String,
}

type Resolver = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// `ArtifactPlacementLedger`.
pub struct ArtifactPlacementLedger {
    raw_call_by_media: HashMap<String, String>,
    layout_by_media: HashMap<String, HtmlArtifactLayout>,
    resolver: Option<Resolver>,
}

impl Default for ArtifactPlacementLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl ArtifactPlacementLedger {
    /// Create an empty placement ledger.
    pub fn new() -> Self {
        Self { raw_call_by_media: HashMap::new(), layout_by_media: HashMap::new(), resolver: None }
    }

    /// Record a media id's producing raw tool-call id and layout.
    /// First call wins the position; latest call wins the layout.
    pub fn record(&mut self, media_id: &str, raw_tool_call_id: &str, layout: HtmlArtifactLayout) {
        self.raw_call_by_media.entry(media_id.to_owned()).or_insert_with(|| raw_tool_call_id.to_owned());
        self.layout_by_media.insert(media_id.to_owned(), layout);
    }

    /// Install the resolver translating raw provider tool call ids to public `call-N` ids.
    pub fn set_resolver<F>(&mut self, resolver: F)
    where
        F: Fn(&str) -> Option<String> + Send + Sync + 'static,
    {
        self.resolver = Some(Box::new(resolver));
    }

    /// Resolve a media id to its public tool call id.
    pub fn public_id_for(&self, media_id: &str) -> Option<String> {
        let raw = self.raw_call_by_media.get(media_id)?;
        self.resolver.as_ref().and_then(|r| r(raw))
    }

    /// Latest layout recorded for a media id (defaults to `Column`).
    pub fn layout_for(&self, media_id: &str) -> HtmlArtifactLayout {
        self.layout_by_media.get(media_id).copied().unwrap_or(HtmlArtifactLayout::Column)
    }

    /// Build persisted placements for the given HTML artifact media ids.
    pub fn placements_for(&self, media_ids: &[&str]) -> Option<Vec<HtmlArtifactPlacementV1>> {
        let mut out = Vec::new();
        for &media_id in media_ids {
            if let Some(tool_call_id) = self.public_id_for(media_id) {
                let layout =
                    if self.layout_for(media_id) == HtmlArtifactLayout::Wide { Some("wide".to_owned()) } else { None };
                out.push(HtmlArtifactPlacementV1 { media_id: media_id.to_owned(), tool_call_id, layout });
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }
}

/// `imageAttachmentPlacements`.
pub fn image_attachment_placements(
    ledger: &ArtifactPlacementLedger,
    attachment_ids: &[&str],
) -> Option<Vec<ChatImagePlacementV1>> {
    let mut out = Vec::new();
    for &id in attachment_ids {
        if let Some(tool_call_id) = ledger.public_id_for(id) {
            out.push(ChatImagePlacementV1 { attachment_id: id.to_owned(), tool_call_id });
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// `presentPlacedImage`.
pub fn present_placed_image<F>(
    ledger: &mut ArtifactPlacementLedger,
    attachment_id: &str,
    raw_tool_call_id: &str,
    mut announce: F,
) where
    F: FnMut(Option<String>),
{
    ledger.record(attachment_id, raw_tool_call_id, HtmlArtifactLayout::Column);
    let tool_call_id = ledger.public_id_for(attachment_id);
    announce(tool_call_id);
}

/// Parse stored `htmlArtifactPlacements` leniently.
pub fn parse_html_artifact_placements(value: &Value) -> Option<Vec<HtmlArtifactPlacementV1>> {
    let arr = value.as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in arr.iter().take(40) {
        let Some(obj) = item.as_object() else { continue };
        let Some(media_id) =
            obj.get("mediaId").and_then(Value::as_str).filter(|s| crate::generative_ui::is_html_artifact_media_id(s))
        else {
            continue;
        };
        let Some(tool_call_id) =
            obj.get("toolCallId").and_then(Value::as_str).filter(|s| !s.is_empty() && s.encode_utf16().count() <= 256)
        else {
            continue;
        };
        if !seen.insert(media_id.to_owned()) {
            continue;
        }
        let layout = match obj.get("layout").and_then(Value::as_str) {
            Some("wide") => Some("wide".to_owned()),
            _ => None,
        };
        out.push(HtmlArtifactPlacementV1 {
            media_id: media_id.to_owned(),
            tool_call_id: tool_call_id.to_owned(),
            layout,
        });
    }
    if out.is_empty() { None } else { Some(out) }
}
