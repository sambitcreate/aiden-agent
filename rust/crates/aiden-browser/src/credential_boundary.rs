//! Credential boundary for Bot browsers (`main/services/browser/credential-boundary.ts`):
//! screenshot masking, accessibility-tree scrubbing, locator boundary guards, and text-inserting key detection.

use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::credential_fields::{
    CdpPort, SensitiveFieldBoxes, SensitiveFieldReach, is_sensitive_field, sensitive_field_boxes,
};
use crate::policies::{CREDENTIAL_MASK_GRAY, CREDENTIAL_MASK_PADDING, CssRect, css_rects_to_image_rects, paint_rects};
use crate::types::{BrowserElement, BrowserImage, BrowserSnapshot};

/// Mutable RGBA/BGRA bitmap for pixel-level credential masking (`RawBitmap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBitmap {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Raw 4-byte-per-pixel buffer.
    pub data: Vec<u8>,
}

/// Screenshot omission explanations (`BROWSER_IMAGE_OMITTED`).
pub const BROWSER_IMAGE_OMITTED_FRAME: &str = "The screenshot was left out: part of this page is in a frame Aiden can't check for password, code or card fields. Use the page text instead.";
/// Zoom omission explanation.
pub const BROWSER_IMAGE_OMITTED_ZOOM: &str = "The screenshot was left out: the page is zoomed in, so password, code or card fields couldn't be covered. Use the page text instead.";
/// Changed-during-capture omission explanation.
pub const BROWSER_IMAGE_OMITTED_CHANGED: &str =
    "The screenshot was left out: the page changed while it was captured. Take another snapshot.";
/// Unreadable-DOM omission explanation.
pub const BROWSER_IMAGE_OMITTED_UNREADABLE: &str = "The screenshot was left out: Aiden couldn't check this page for password, code or card fields. Use the page text instead.";
/// Note appended when sensitive fields were painted over (`BROWSER_IMAGE_MASKED_NOTE`).
pub const BROWSER_IMAGE_MASKED_NOTE: &str = "Password, one-time code and card fields are covered with gray in the screenshot. Never ask the person for what is in them.";

/// Boundary refusal messages.
pub const BROWSER_BOUNDARY_ACTION_REFUSED: &str =
    "A Bot's browser can't run page scripts, record, or open local files.";
/// Refusal when tab is held for the person.
pub const BROWSER_HELD_TAB_REFUSED: &str = "The person is using this tab. Wait for them to finish.";
/// Refusal when Bot tries to type into a sensitive field.
pub const BROWSER_SENSITIVE_TYPING_REFUSED: &str =
    "A Bot can't type into a password, one-time code or card field. Hand this step to the person.";
/// Refusal when Bot tries to type into an opaque cross-site frame.
pub const BROWSER_OPAQUE_TYPING_REFUSED: &str = "A Bot can't type into a field inside this frame, because Aiden can't check what kind of field it is. Hand this step to the person.";
/// Refusal for `[value=...]` / backslash selectors.
pub const BROWSER_VALUE_SELECTOR_REFUSED: &str =
    "A Bot can't find fields by what is typed in them. Use a role, label or text locator.";
/// Refusal for XPath selectors.
pub const BROWSER_XPATH_SELECTOR_REFUSED: &str =
    "A Bot can't use XPath locators. Use a role, label, text or CSS locator.";
/// Refusal for CSS comments in Bot locators.
pub const BROWSER_COMMENT_SELECTOR_REFUSED: &str =
    "A Bot's locators can't contain CSS comments. Remove the /* */ part.";
/// Refusal for quoted attribute names (`["checked"]`).
pub const BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED: &str = "A Bot's locators can't put an attribute name in quotes. Write it without them, as in internal:role=button[name=\"Pay\"].";
/// Refusal for state pseudo-classes (`:checked`, `:valid`, etc.).
pub const BROWSER_STATE_SELECTOR_REFUSED: &str = "A Bot can't find fields by their state (checked, selected, empty, valid or in range). Use a role locator, such as internal:role=checkbox[checked=true].";
/// Refusal when Playwright runtime lacks expected engines/caches.
pub const BROWSER_LOCATOR_UNCHECKED_REFUSED: &str = "Aiden couldn't check this locator against password, code or card fields. Use the page snapshot's element references.";
/// Covered target message.
pub const BROWSER_COVERED_TARGET: &str = "Another element covers the target.";
/// Covered-or-moved target message.
pub const BROWSER_COVERED_OR_MOVED_TARGET: &str = "Another element covers the target or it moved.";
/// A tab whose held-field observation was lost cannot be read by the Bot
/// (`HELD_FIELDS_UNOBSERVED` in `service.ts`).
pub const HELD_FIELDS_UNOBSERVED: &str = "This tab's password protection was not ready when it was released. Ask the person to close it and open the page in a new tab.";
/// Refusal when an agent command targets a Bot's workspace without its credential boundary.
pub const BROWSER_BELONGS_TO_BOT: &str = "This browser belongs to a Bot.";
/// Refusal when a credential-boundary port is used outside a Bot's agent browser.
pub const BROWSER_PORT_BELONGS_TO_BOT: &str = "This browser port belongs to a Bot.";
/// Title a held tab shows the Bot instead of the person's page title.
pub const BROWSER_HELD_TAB_TITLE: &str = "In use by the person";
/// Title a tab shows the Bot after its held-field observation was lost.
pub const BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE: &str = "Password protection unavailable";
/// Element grab is refused in a Bot's browser.
pub const BROWSER_BOT_GRAB_REFUSED: &str = "Element grab is unavailable in a Bot browser.";
/// Actions a Bot's browser port never runs (`BOUNDARY_REFUSED_ACTIONS` in `service.ts`).
pub const BROWSER_BOUNDARY_REFUSED_ACTIONS: [&str; 11] = [
    "evaluate",
    "record_start",
    "record_stop",
    "open_file",
    "annotate",
    "grab",
    "annotation_preview",
    "annotation_reset",
    "annotation_submit",
    "screenshot",
    "devtools",
];

/// Isolated-world viewport measurement (`BoundaryViewport`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundaryViewport {
    /// CSS viewport width.
    pub width: f64,
    /// CSS viewport height.
    pub height: f64,
    /// Visual viewport pinch scale (`1.0` when unzoomed).
    pub scale: f64,
    /// Horizontal scroll offset.
    pub scroll_x: f64,
    /// Vertical scroll offset.
    pub scroll_y: f64,
}

/// Host port for [`mask_browser_snapshot_image`] (`CredentialBoundaryPort`).
#[async_trait::async_trait]
pub trait CredentialBoundaryPort: Send + Sync {
    /// CDP connection.
    fn cdp(&self) -> &dyn CdpPort;
    /// Previously remembered sensitive field ids.
    fn remembered(&self) -> HashSet<i64> {
        HashSet::new()
    }
    /// Measure viewport in isolated world.
    async fn viewport(&self) -> Result<BoundaryViewport, String>;
    /// Monotonic document revision string (changes on any navigation/reload).
    fn document_revision(&self) -> String;
    /// Capture screenshot bytes.
    async fn capture(&self) -> Result<BrowserImage, String>;
    /// Decode image to mutable RGBA bitmap.
    fn decode(&self, image: &BrowserImage) -> Result<RawBitmap, String>;
    /// Encode masked RGBA bitmap back to `BrowserImage`.
    fn encode(&self, bitmap: &RawBitmap) -> BrowserImage;
}

/// Result of [`mask_browser_snapshot_image`] (`MaskedSnapshotImage`).
#[derive(Debug, Clone, PartialEq)]
pub enum MaskedSnapshotImage {
    /// Image captured (and masked if `masked > 0`).
    Masked { image: BrowserImage, sensitive: HashSet<i64>, masked: usize },
    /// Image omitted with fail-closed explanation.
    Omitted { omitted: String, sensitive: HashSet<i64> },
}

fn hull(left: CssRect, right: CssRect) -> CssRect {
    let x = left.x.min(right.x);
    let y = left.y.min(right.y);
    CssRect {
        x,
        y,
        width: (left.x + left.width).max(right.x + right.width) - x,
        height: (left.y + left.height).max(right.y + right.height) - y,
    }
}

/// Compute union/hull of every sensitive field box seen before or after capture (`sensitiveAreas`).
pub fn sensitive_areas(before: &SensitiveFieldBoxes, after: &SensitiveFieldBoxes) -> Vec<CssRect> {
    let mut areas: IndexMap<i64, CssRect> = IndexMap::new();
    for field in before.fields.iter().chain(after.fields.iter()) {
        if let Some(existing) = areas.get_mut(&field.backend_node_id) {
            *existing = hull(*existing, field.box_rect);
        } else {
            areas.insert(field.backend_node_id, field.box_rect);
        }
    }
    areas.into_values().collect()
}

/// Fail-closed screenshot capture and sensitive-field pixel masking (`maskBrowserSnapshotImage`).
pub async fn mask_browser_snapshot_image(port: &dyn CredentialBoundaryPort) -> MaskedSnapshotImage {
    let revision = port.document_revision();
    let remembered = port.remembered();
    let viewport = match port.viewport().await {
        Ok(v) => v,
        Err(_) => {
            return MaskedSnapshotImage::Omitted {
                omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(),
                sensitive: HashSet::new(),
            };
        }
    };
    let before = match sensitive_field_boxes(port.cdp(), viewport.width, viewport.height, &remembered).await {
        Ok(b) => b,
        Err(_) => {
            return MaskedSnapshotImage::Omitted {
                omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(),
                sensitive: HashSet::new(),
            };
        }
    };
    if before.opaque_frames > 0 {
        return MaskedSnapshotImage::Omitted {
            omitted: BROWSER_IMAGE_OMITTED_FRAME.to_owned(),
            sensitive: before.sensitive.into_iter().collect(),
        };
    }
    if viewport.scale != 1.0 {
        return MaskedSnapshotImage::Omitted {
            omitted: BROWSER_IMAGE_OMITTED_ZOOM.to_owned(),
            sensitive: before.sensitive.into_iter().collect(),
        };
    }
    let image = match port.capture().await {
        Ok(img) => img,
        Err(_) => {
            return MaskedSnapshotImage::Omitted {
                omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(),
                sensitive: before.sensitive.into_iter().collect(),
            };
        }
    };
    let after = match sensitive_field_boxes(port.cdp(), viewport.width, viewport.height, &remembered).await {
        Ok(a) => a,
        Err(_) => {
            return MaskedSnapshotImage::Omitted {
                omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(),
                sensitive: before.sensitive.into_iter().collect(),
            };
        }
    };
    let after_viewport = match port.viewport().await {
        Ok(v) => v,
        Err(_) => {
            return MaskedSnapshotImage::Omitted {
                omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(),
                sensitive: before.sensitive.into_iter().collect(),
            };
        }
    };
    let mut sensitive: HashSet<i64> = before.sensitive.iter().copied().collect();
    sensitive.extend(after.sensitive.iter().copied());
    if after.opaque_frames > 0 {
        return MaskedSnapshotImage::Omitted { omitted: BROWSER_IMAGE_OMITTED_FRAME.to_owned(), sensitive };
    }
    if port.document_revision() != revision || viewport != after_viewport {
        return MaskedSnapshotImage::Omitted { omitted: BROWSER_IMAGE_OMITTED_CHANGED.to_owned(), sensitive };
    }
    let areas = sensitive_areas(&before, &after);
    if areas.is_empty() {
        return MaskedSnapshotImage::Masked { image, sensitive, masked: 0 };
    }
    let mut bitmap = match port.decode(&image) {
        Ok(b) => b,
        Err(_) => {
            return MaskedSnapshotImage::Omitted { omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(), sensitive };
        }
    };
    let rects = match css_rects_to_image_rects(
        &areas,
        viewport.width,
        viewport.height,
        bitmap.width,
        bitmap.height,
        CREDENTIAL_MASK_PADDING,
    ) {
        Ok(r) => r,
        Err(_) => {
            return MaskedSnapshotImage::Omitted { omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(), sensitive };
        }
    };
    if paint_rects(bitmap.width, bitmap.height, &mut bitmap.data, &rects, CREDENTIAL_MASK_GRAY).is_err() {
        return MaskedSnapshotImage::Omitted { omitted: BROWSER_IMAGE_OMITTED_UNREADABLE.to_owned(), sensitive };
    }
    let masked = areas.len();
    MaskedSnapshotImage::Masked { image: port.encode(&bitmap), sensitive, masked }
}

fn source_related_ids(source: &serde_json::Value) -> Vec<Option<i64>> {
    let mut ids = Vec::new();
    for key in ["value", "attributeValue", "nativeSourceValue"] {
        if let Some(arr) = source.get(key).and_then(|v| v.get("relatedNodes")).and_then(|v| v.as_array()) {
            for node in arr {
                ids.push(node.get("backendDOMNodeId").and_then(|v| v.as_i64()));
            }
        }
    }
    ids
}

fn without_related_text(value: &serde_json::Value, reads_any: &dyn Fn(Option<i64>) -> bool) -> serde_json::Value {
    match value {
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(|v| without_related_text(v, reads_any)).collect())
        }
        serde_json::Value::Object(map) => {
            let mut copy = serde_json::Map::new();
            for (k, v) in map {
                if k == "relatedNodes"
                    && let Some(arr) = v.as_array()
                {
                    let cleaned: Vec<serde_json::Value> = arr
                        .iter()
                        .map(|node| {
                            if let Some(obj) = node.as_object()
                                && obj.contains_key("text")
                                && reads_any(obj.get("backendDOMNodeId").and_then(|id| id.as_i64()))
                            {
                                let mut stripped = obj.clone();
                                stripped.remove("text");
                                serde_json::Value::Object(stripped)
                            } else {
                                node.clone()
                            }
                        })
                        .collect();
                    copy.insert(k.clone(), serde_json::Value::Array(cleaned));
                } else {
                    copy.insert(k.clone(), without_related_text(v, reads_any));
                }
            }
            serde_json::Value::Object(copy)
        }
        other => other.clone(),
    }
}

fn scrub_ax_name(
    name: &serde_json::Value,
    id: i64,
    reach: &SensitiveFieldReach,
    reads_any: &dyn Fn(Option<i64>) -> bool,
) -> serde_json::Value {
    let reads_other = |node: Option<i64>| -> bool {
        let Some(nid) = node else { return true };
        if !reach.known.contains(&nid) {
            return true;
        }
        reach.reads.get(&nid).is_some_and(|fields| fields.iter().any(|&f| f != id))
    };
    let sources = name.get("sources").and_then(|v| v.as_array());
    let involved = reads_any(Some(id))
        || sources.is_some_and(|srcs| srcs.iter().any(|s| source_related_ids(s).into_iter().any(reads_any)));
    if !involved {
        return name.clone();
    }
    let used = sources.and_then(|srcs| {
        srcs.iter().find(|s| {
            s.get("value").is_some_and(|v| !v.is_null()) && s.get("superseded").and_then(|v| v.as_bool()) != Some(true)
        })
    });
    let links = used.map(source_related_ids).unwrap_or_default();
    let fixed = used.is_some_and(|u| {
        let ty = u.get("type").and_then(|v| v.as_str());
        let attr = u.get("attribute").and_then(|v| v.as_str());
        links.is_empty() && ((ty == Some("attribute") && attr != Some("aria-labelledby")) || ty == Some("placeholder"))
    });
    let blank = if fixed {
        false
    } else if used.and_then(|u| u.get("type")).and_then(|v| v.as_str()) == Some("relatedElement") && !links.is_empty() {
        links.into_iter().any(reads_other)
    } else {
        reads_other(Some(id)) || reach.self_named.contains(&id)
    };
    if blank {
        return serde_json::json!({ "type": name.get("type").cloned().unwrap_or(serde_json::Value::Null), "value": "" });
    }
    if let Some(obj) = name.as_object()
        && obj.get("sources").is_some_and(|v| v.is_array())
    {
        let mut copy = obj.clone();
        copy.insert("sources".to_owned(), serde_json::Value::Array(used.cloned().into_iter().collect()));
        return serde_json::Value::Object(copy);
    }
    name.clone()
}

fn scrub_accessibility(tree: &serde_json::Value, reach: &SensitiveFieldReach) -> serde_json::Value {
    let Some(nodes) = tree.get("nodes").and_then(|v| v.as_array()) else {
        return tree.clone();
    };
    if reach.sensitive.is_empty() {
        return tree.clone();
    }
    let mut by_id: HashMap<&str, &serde_json::Value> = HashMap::new();
    for node in nodes {
        if let Some(nid) = node.get("nodeId").and_then(|v| v.as_str()) {
            by_id.insert(nid, node);
        }
    }
    let child_ids = |node: Option<&&serde_json::Value>| -> Vec<String> {
        node.and_then(|n| n.get("childIds"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };

    let mut dropped = HashSet::new();
    let mut queue: Vec<String> = Vec::new();
    for node in nodes {
        let Some(id) = node.get("backendDOMNodeId").and_then(|v| v.as_i64()) else {
            continue;
        };
        if reach.sensitive.contains(&id) {
            queue.extend(child_ids(Some(&node)));
        } else if (reach.inside.contains(&id) || !reach.known.contains(&id))
            && let Some(nid) = node.get("nodeId").and_then(|v| v.as_str())
        {
            queue.push(nid.to_owned());
        }
    }
    while let Some(nid) = queue.pop() {
        if !dropped.insert(nid.clone()) {
            continue;
        }
        queue.extend(child_ids(by_id.get(nid.as_str())));
    }

    let reads_any = |id: Option<i64>| -> bool {
        let Some(nid) = id else { return true };
        !reach.known.contains(&nid) || reach.reads.get(&nid).is_some_and(|s| !s.is_empty())
    };

    let mut scrubbed_nodes = Vec::with_capacity(nodes.len());
    for node in nodes {
        if node.get("nodeId").and_then(|v| v.as_str()).is_some_and(|nid| dropped.contains(nid)) {
            continue;
        }
        let Some(id) = node.get("backendDOMNodeId").and_then(|v| v.as_i64()) else {
            scrubbed_nodes.push(node.clone());
            continue;
        };
        let Some(mut obj) = node.as_object().cloned() else {
            scrubbed_nodes.push(node.clone());
            continue;
        };
        let holds_other = reach.holds.get(&id).is_some_and(|fields| fields.iter().any(|&f| f != id));
        if reach.sensitive.contains(&id) || holds_other {
            obj.remove("value");
            if let Some(props) = obj.get("properties").and_then(|v| v.as_array()) {
                let kept: Vec<serde_json::Value> = props
                    .iter()
                    .filter(|p| p.get("name").and_then(|v| v.as_str()) != Some("valuetext"))
                    .cloned()
                    .collect();
                obj.insert("properties".to_owned(), serde_json::Value::Array(kept));
            }
        }
        if reach.sensitive.contains(&id) {
            obj.remove("childIds");
        }
        if let Some(name) = obj.get("name")
            && name.is_object()
        {
            let scrubbed = scrub_ax_name(name, id, reach, &reads_any);
            obj.insert("name".to_owned(), scrubbed);
        }
        if let Some(desc) = obj.get("description")
            && desc.is_object()
            && desc.get("value").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty())
            && reach.described_by.get(&id).is_some_and(|targets| targets.iter().any(|&t| reads_any(Some(t))))
        {
            let ty = desc.get("type").cloned().unwrap_or(serde_json::Value::Null);
            obj.insert("description".to_owned(), serde_json::json!({ "type": ty, "value": "" }));
        }
        scrubbed_nodes.push(without_related_text(&serde_json::Value::Object(obj), &reads_any));
    }

    let mut out = tree.as_object().cloned().unwrap_or_default();
    out.insert("nodes".to_owned(), serde_json::Value::Array(scrubbed_nodes));
    serde_json::Value::Object(out)
}

fn element_is_sensitive(element: &BrowserElement) -> bool {
    let flat: Vec<String> = element
        .attributes
        .as_ref()
        .map(|m| m.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect())
        .unwrap_or_default();
    is_sensitive_field(&element.tag, Some(&flat))
}

fn structural_selector(element: &BrowserElement) -> String {
    let tag_ok = !element.tag.is_empty()
        && element.tag.as_bytes()[0].is_ascii_lowercase()
        && element.tag.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let tag = if tag_ok { element.tag.as_str() } else { "*" };
    let mut out = tag.to_owned();
    if let Some(attrs) = &element.attributes {
        for key in ["type", "autocomplete", "name"] {
            if let Some(val) = attrs.get(key) {
                let encoded = serde_json::to_string(val).unwrap_or_else(|_| format!("\"{val}\""));
                out.push_str(&format!("[{key}={encoded}]"));
            }
        }
    }
    out
}

fn scrub_element(element: &BrowserElement) -> BrowserElement {
    if !element_is_sensitive(element) {
        return element.clone();
    }
    let attrs = element.attributes.as_ref();
    let text = attrs
        .and_then(|m| m.get("aria-label").or_else(|| m.get("placeholder")))
        .map(|s| s.chars().take(500).collect())
        .unwrap_or_default();
    let text_engine =
        Regex::new(r"(?i)(?:^|>>|\s)\s*(?:internal:)?(?:has-)?text\s*=|:(?:has-)?text(?:-is|-matches)?\s*\(").ok();
    let selector = if text_engine.is_some_and(|re| re.is_match(&element.selector)) {
        structural_selector(element)
    } else {
        element.selector.clone()
    };
    BrowserElement { text, selector, ..element.clone() }
}

/// Scrub sensitive field values from a snapshot's elements and accessibility tree
/// (`scrubBrowserSnapshot`).
pub fn scrub_browser_snapshot(snapshot: &BrowserSnapshot, reach: &SensitiveFieldReach) -> BrowserSnapshot {
    BrowserSnapshot {
        elements: snapshot.elements.iter().map(scrub_element).collect(),
        accessibility_tree: snapshot.accessibility_tree.as_ref().map(|t| scrub_accessibility(t, reach)),
        ..snapshot.clone()
    }
}

/// Strip stack traces and surface only the clean boundary refusal sentence (`boundaryRefusalOf`).
pub fn boundary_refusal_of(message: &str) -> String {
    for sentence in [
        BROWSER_SENSITIVE_TYPING_REFUSED,
        BROWSER_OPAQUE_TYPING_REFUSED,
        BROWSER_XPATH_SELECTOR_REFUSED,
        BROWSER_STATE_SELECTOR_REFUSED,
        BROWSER_VALUE_SELECTOR_REFUSED,
        BROWSER_COMMENT_SELECTOR_REFUSED,
        BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
        BROWSER_LOCATOR_UNCHECKED_REFUSED,
    ] {
        if message.contains(sentence) {
            return sentence.to_owned();
        }
    }
    message.to_owned()
}

/// Refuse Bot locators that inspect field values, states, XPath, quoted attribute names, or CSS comments
/// (`assertBoundarySelector`).
pub fn assert_boundary_selector(selector: Option<&str>) -> Result<(), String> {
    let Some(selector) = selector else { return Ok(()) };
    let comment_re = Regex::new(r"/\*[\s\S]*?(?:\*/|$)").map_err(|e| e.to_string())?;
    let uncommented = comment_re.replace_all(selector, "");
    let value_re = Regex::new(r"(?i)\[\s*(?:[\w*-]*\|)?value\b|\\").map_err(|e| e.to_string())?;
    if value_re.is_match(selector) || value_re.is_match(&uncommented) {
        return Err(BROWSER_VALUE_SELECTOR_REFUSED.to_owned());
    }
    let state_re = Regex::new(
        r"(?i):(?:(?:-webkit-|-internal-)?autofill|(?:checked|indeterminate|default|placeholder-shown|(?:user-)?(?:in)?valid|in-range|out-of-range|empty|blank)(?:$|[^\w-])|(?:state|dir)\s*\()",
    )
    .map_err(|e| e.to_string())?;
    if state_re.is_match(selector) || state_re.is_match(&uncommented) {
        return Err(BROWSER_STATE_SELECTOR_REFUSED.to_owned());
    }
    let xpath_re = Regex::new(
        r#"(?i)(?:^|>>|\*?\s*(?:internal:(?:has|has-not|and|or|chain)|left-of|right-of|above|below|near)\s*=\s*")\s*\*?\s*(?:xpath(?::light)?\s*=|\(*//|\.\.)"#,
    )
    .map_err(|e| e.to_string())?;
    if xpath_re.is_match(selector) || xpath_re.is_match(&uncommented) {
        return Err(BROWSER_XPATH_SELECTOR_REFUSED.to_owned());
    }
    let quoted_re = Regex::new(r#"\[\s*["']"#).map_err(|e| e.to_string())?;
    if quoted_re.is_match(selector) {
        return Err(BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED.to_owned());
    }
    if selector.contains("/*") {
        return Err(BROWSER_COMMENT_SELECTOR_REFUSED.to_owned());
    }
    Ok(())
}

/// Whether a `browser_press` key inserts text or pastes into the focused field (`browserKeyInsertsText`).
pub fn browser_key_inserts_text(key: &str, modifiers: &[&str]) -> bool {
    let mut parts: Vec<&str> = key.split('+').collect();
    let last = parts.pop().unwrap_or("");
    let mut names: HashSet<String> = parts.into_iter().map(str::to_ascii_lowercase).collect();
    names.extend(modifiers.iter().map(|m| m.to_ascii_lowercase()));
    if names.is_empty() {
        return last.chars().count() == 1;
    }
    let paste =
        (names.contains("control") || names.contains("ctrl") || names.contains("meta") || names.contains("command"))
            && last.eq_ignore_ascii_case("v");
    paste || (names.contains("shift") && last == "Insert")
}

/// In-page helpers run in Aiden's isolated world (`BROWSER_SENSITIVE_FIELD_SOURCE`).
pub const BROWSER_SENSITIVE_FIELD_SOURCE: &str = r#"const __aidenSensitiveNow=(e)=>{if(!e||e.nodeType!==1)return false;const n=String(e.localName||"").toLowerCase();if(n==="input"&&String(e.getAttribute("type")||"").trim().toLowerCase()==="password")return true;const scope=new Set(["shipping","billing","home","work","mobile","fax","pager","webauthn"]);return String(e.getAttribute("autocomplete")||"").toLowerCase().split(/\s+/).filter(t=>t&&!t.startsWith("section-")&&!scope.has(t)).some(t=>t==="current-password"||t==="new-password"||t==="one-time-code"||t.startsWith("cc-"));};const __aidenSensitive=(e)=>__aidenSensitiveNow(e)||Boolean(e&&globalThis.__aidenRecalledFields?.has(e));const __aidenFocused=()=>{let e=document.activeElement;for(let i=0;i<32&&e;i+=1){if(e.shadowRoot&&e.shadowRoot.activeElement){e=e.shadowRoot.activeElement;continue;}const n=String(e.localName||"").toLowerCase();if(n==="iframe"||n==="frame"||n==="object"||n==="embed"||n==="fencedframe"){let d=null;try{d=e.contentDocument;}catch{d=null;}if(!d)return{element:e,opaque:true};const inner=d.activeElement;if(!inner||inner===d.body||inner===d.documentElement)return{element:e,opaque:false};e=inner;continue;}break;}return{element:e,opaque:false};};"#;

/// Called on a field via `Runtime.callFunctionOn` to remember it as sensitive in-page
/// (`BROWSER_RECALL_FIELD_FUNCTION`).
pub const BROWSER_RECALL_FIELD_FUNCTION: &str =
    "function(){(globalThis.__aidenRecalledFields??=new WeakSet()).add(this);}";

/// Roles Playwright's accessible name never takes from an element's own content
/// (`BROWSER_BOUNDARY_AUTHOR_NAMED_ROLES`).
pub const BROWSER_BOUNDARY_AUTHOR_NAMED_ROLES: &[&str] = &[
    "alert",
    "alertdialog",
    "application",
    "article",
    "banner",
    "blockquote",
    "combobox",
    "complementary",
    "contentinfo",
    "dialog",
    "document",
    "feed",
    "figure",
    "form",
    "grid",
    "group",
    "img",
    "list",
    "listbox",
    "listitem",
    "log",
    "main",
    "marquee",
    "math",
    "menu",
    "menubar",
    "meter",
    "navigation",
    "note",
    "progressbar",
    "radiogroup",
    "region",
    "rowgroup",
    "scrollbar",
    "search",
    "searchbox",
    "separator",
    "slider",
    "spinbutton",
    "status",
    "table",
    "tablist",
    "tabpanel",
    "textbox",
    "timer",
    "toolbar",
    "tree",
    "treegrid",
];

const BOUNDARY_SELECTOR_ENGINES: &[&str] = &[
    "xpath",
    "xpath:light",
    "role",
    "text",
    "text:light",
    "id",
    "id:light",
    "data-testid",
    "data-testid:light",
    "data-test-id",
    "data-test-id:light",
    "data-test",
    "data-test:light",
    "css",
    "nth",
    "visible",
    "internal:control",
    "internal:has",
    "internal:has-not",
    "internal:and",
    "internal:or",
    "internal:chain",
    "internal:label",
    "internal:text",
    "internal:has-text",
    "internal:has-not-text",
    "internal:attr",
    "internal:testid",
    "internal:role",
    "internal:describe",
    "aria-ref",
];

const BOUNDARY_CSS_FUNCTIONS: &[&str] = &[
    "not",
    "is",
    "where",
    "has",
    "scope",
    "light",
    "visible",
    "text",
    "text-is",
    "text-matches",
    "has-text",
    "right-of",
    "left-of",
    "above",
    "below",
    "near",
    "nth-match",
];

const BOUNDARY_ATTRIBUTE_TEST_ENGINES: &[&str] = &["css", "internal:attr", "internal:testid"];
const BOUNDARY_ATTRIBUTE_NAME_ENGINES: &[&str] = &["css", "internal:attr", "internal:testid", "role", "internal:role"];

/// Isolated-world accessible-name reachability helper (`BROWSER_BOUNDARY_NAME_SOURCE`).
pub fn browser_boundary_name_source() -> String {
    let authored = serde_json::to_string(BROWSER_BOUNDARY_AUTHOR_NAMED_ROLES).unwrap_or_default();
    format!(
        r##"const __aidenNameReadsField=(()=>{{
const parent=(e)=>e.parentElement||(e.parentNode&&e.parentNode.host)||null;
const inside=(e)=>{{for(let a=parent(e);a;a=parent(a))if(__aidenSensitive(a))return true;return false;}};
const children=(e)=>[...e.children,...(e.shadowRoot?e.shadowRoot.children:[]),...(e.localName==="slot"&&typeof e.assignedElements==="function"?e.assignedElements({{flatten:true}}):[])];
const refs=(e,name)=>{{const value=e.getAttribute(name);const root=e.getRootNode();const found=[];if(!value||!root||typeof root.querySelector!=="function")return found;for(const id of new Set([...value.split(" "),...value.split(/\s+/)])){{if(!id)continue;const target=root.querySelector("#"+CSS.escape(id));if(target)found.push(target);}}return found;}};
const reaches=(c,from,self)=>{{const seen=new Set(self?[]:[c]);const queue=[...from];let budget=20000;while(queue.length>0){{const e=queue.pop();if(seen.has(e))continue;seen.add(e);if(--budget<0||__aidenSensitive(e))return true;queue.push(...children(e),...refs(e,"aria-owns"),...refs(e,"aria-labelledby"),...(e.labels||[]));}}return false;}};
const authored=new Set({authored});
const captions=new Set(["legend","caption","figcaption","title"]);
const own=(c)=>{{const role=String(globalThis.__aidenPlaywright.utils.getAriaRole(c)||"");const all=children(c);return authored.has(role)&&String(c.localName).toLowerCase()!=="summary"?all.filter((e)=>captions.has(String(e.localName).toLowerCase())):all;}};
return (c,body)=>{{
if(inside(c))return true;
const named=/name|\\/i.test(body),described=/description|\\/i.test(body);
if(!named&&!described)return false;
if(__aidenSensitive(c)&&!["input","textarea","select"].includes(String(c.localName).toLowerCase()))return true;
if(described&&reaches(c,refs(c,"aria-describedby"),true))return true;
if(!named)return false;
const label=c.getAttribute("aria-label");
if(!c.hasAttribute("aria-labelledby")&&label&&label.trim())return false;
return reaches(c,refs(c,"aria-labelledby"),true)||reaches(c,[...own(c),...refs(c,"aria-owns"),...(c.labels||[])],false);}};
}})();
const __aidenBoundaryName=(e)=>__aidenNameReadsField(e,"name")?"":String(globalThis.__aidenPlaywright.utils.getElementAccessibleNameText(e,false)||"");"##
    )
}

fn browser_boundary_scope_source() -> String {
    let engines = serde_json::to_string(BOUNDARY_SELECTOR_ENGINES).unwrap_or_default();
    let css_fns = serde_json::to_string(BOUNDARY_CSS_FUNCTIONS).unwrap_or_default();
    let unchecked = serde_json::to_string(BROWSER_LOCATOR_UNCHECKED_REFUSED).unwrap_or_default();
    format!(
        r#"const __aidenBoundaryScope=(run)=>{{
const p=globalThis.__aidenPlaywright;const evaluator=p&&p._evaluator;const cache=evaluator&&evaluator._cacheText;const engines=p&&p._engines;
const known=(map,names)=>map instanceof Map&&[...map.keys()].every((name)=>names.includes(name));
const roles=engines instanceof Map?["role","internal:role"].map((name)=>[name,engines.get(name)]):[];
if(!(cache instanceof Map)||typeof evaluator.begin!=="function"||typeof evaluator.end!=="function"||!known(engines,{engines})||!known(evaluator._engines,{css_fns})||roles.length===0||roles.some(([,engine])=>!engine||typeof engine.queryAll!=="function"))throw new Error({unchecked});
evaluator.begin();
try{{
for(const key of Object.keys(evaluator)){{const value=evaluator[key];if(key.startsWith("_cache")&&value instanceof Map)value.clear();}}
const blank=(node)=>cache.set(node,{{full:"",normalized:"",immediate:[]}});
const blankAll=(root)=>{{for(const e of root.querySelectorAll("*")){{blank(e);if(e.shadowRoot){{blank(e.shadowRoot);blankAll(e.shadowRoot);}}}}}};
let fields=0;
const hide=(root)=>{{for(const e of root.querySelectorAll("*")){{if(__aidenSensitive(e)){{fields+=1;blank(e);blankAll(e);if(e.shadowRoot){{blank(e.shadowRoot);blankAll(e.shadowRoot);}}}}else if(e.shadowRoot)hide(e.shadowRoot);}}}};
hide(document);
if(fields>0)for(const [name,engine] of roles)engines.set(name,{{queryAll:(root,body)=>{{const states=/\[\s*["']?\s*(?:checked|selected)\b/i.test(String(body));return engine.queryAll(root,body).filter((e)=>!__aidenNameReadsField(e,String(body))&&!(states&&__aidenSensitive(e)));}}}});
return run();
}}finally{{for(const [name,engine] of roles)engines.set(name,engine);evaluator.end();}}}};"#
    )
}

fn browser_boundary_query_source() -> String {
    let xpath_refused = serde_json::to_string(BROWSER_XPATH_SELECTOR_REFUSED).unwrap_or_default();
    let test_engines = serde_json::to_string(BOUNDARY_ATTRIBUTE_TEST_ENGINES).unwrap_or_default();
    let name_engines = serde_json::to_string(BOUNDARY_ATTRIBUTE_NAME_ENGINES).unwrap_or_default();
    let value_refused = serde_json::to_string(BROWSER_VALUE_SELECTOR_REFUSED).unwrap_or_default();
    let quoted_refused = serde_json::to_string(BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED).unwrap_or_default();
    let state_refused = serde_json::to_string(BROWSER_STATE_SELECTOR_REFUSED).unwrap_or_default();
    let comment_refused = serde_json::to_string(BROWSER_COMMENT_SELECTOR_REFUSED).unwrap_or_default();
    format!(
        r#"const __aidenBoundaryQuery=(selector)=>{{
const p=globalThis.__aidenPlaywright;const parsed=p.parseSelector(selector);
const nested=(part,test)=>Boolean(part.body&&typeof part.body==="object"&&part.body.parsed&&test(part.body.parsed));
const xpath=(s)=>s.parts.some((part)=>part.name==="xpath"||part.name.startsWith("xpath:")||nested(part,xpath));
if(xpath(parsed))throw new Error({xpath_refused});
const source=(part,names)=>names.includes(part.name)&&typeof part.source==="string"?part.source:"";
const anyPart=(test)=>{{const walk=(s)=>s.parts.some((part)=>test(part)||nested(part,walk));return walk(parsed);}};
const tests=(part)=>source(part,{test_engines}).replace(/\/\*[\s\S]*?(?:\*\/|$)/g,"");
const named=(part)=>source(part,{name_engines});
if(anyPart((part)=>named(part).includes("\\")||/\[\s*(?:[\w*-]*\|)?value\b/i.test(tests(part))))throw new Error({value_refused});
if(anyPart((part)=>/\[\s*["']/.test(named(part))))throw new Error({quoted_refused});
if(anyPart((part)=>/\[\s*(?:[\w*-]*\|)?(?:selected|checked)(?![\w-])/i.test(tests(part))))throw new Error({state_refused});
if(anyPart((part)=>named(part).includes("/*")))throw new Error({comment_refused});
return __aidenBoundaryScope(()=>{{
const found=p.querySelectorAll(parsed,document);
if(found.length>1){{const error=new Error("strict mode violation: this locator matches "+found.length+" elements. Use one that matches exactly one.");delete error.stack;throw error;}}
return found[0];}});}};"#
    )
}

/// Isolated-world expression for the one element a Bot's locator names (`browserBoundaryLocatorExpression`).
pub fn browser_boundary_locator_expression(selector: &str) -> String {
    let name_src = browser_boundary_name_source();
    let scope_src = browser_boundary_scope_source();
    let query_src = browser_boundary_query_source();
    let sel_json = serde_json::to_string(selector).unwrap_or_default();
    format!(
        "(()=>{{{BROWSER_SENSITIVE_FIELD_SOURCE}{name_src}{scope_src}{query_src}return __aidenBoundaryQuery({sel_json});}})()"
    )
}

/// Isolated-world expression for generating Bot-safe selectors for `elements` (`browserBoundarySelectorsExpression`).
pub fn browser_boundary_selectors_expression(elements: &str) -> String {
    let name_src = browser_boundary_name_source();
    let scope_src = browser_boundary_scope_source();
    format!(
        "(()=>{{{BROWSER_SENSITIVE_FIELD_SOURCE}{name_src}{scope_src}const p=globalThis.__aidenPlaywright;const list=[...{elements}];try{{return __aidenBoundaryScope(()=>list.map((e)=>p.generateSelectorSimple(e,{{}})));}}catch{{return list.map((e)=>p.generateSelectorSimple(e,{{noText:true,omitInternalEngines:true}}));}}}})()"
    )
}

/// Isolated-world typing guard JS snippet (`browserTypingGuardSource`).
pub fn browser_typing_guard_source(element_expr: &str) -> String {
    format!(
        "{{const __target={element_expr};const __focus=__aidenFocused();if(__aidenSensitive(__target)||__aidenSensitive(__focus.element))throw new Error({});if(__focus.opaque)throw new Error({});}}",
        serde_json::to_string(BROWSER_SENSITIVE_TYPING_REFUSED).unwrap_or_default(),
        serde_json::to_string(BROWSER_OPAQUE_TYPING_REFUSED).unwrap_or_default(),
    )
}

/// Utility: apply a map of attributes to check whether a key/value map is sensitive.
pub fn attrs_map_is_sensitive(tag: &str, attrs: &BTreeMap<String, String>) -> bool {
    let flat: Vec<String> = attrs.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect();
    is_sensitive_field(tag, Some(&flat))
}
