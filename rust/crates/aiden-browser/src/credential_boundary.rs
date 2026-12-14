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
