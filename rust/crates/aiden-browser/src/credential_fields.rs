//! Sensitive credential field detection, per-process memory, reach graph, and CDP bounding boxes
//! (`main/services/browser/credential-fields.ts`).

use indexmap::{IndexMap, IndexSet};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::policies::CssRect;

const ELEMENT_NODE: u32 = 1;
const REMEMBERED_FIELDS: usize = 512;
const REMEMBERED_PROCESSES: usize = 4;
const MAX_NODES: usize = 200_000;

const FRAME_ELEMENTS: [&str; 6] = ["iframe", "frame", "fencedframe", "object", "embed", "portal"];
const CREDENTIAL_TOKENS: [&str; 3] = ["current-password", "new-password", "one-time-code"];
const SCOPE_TOKENS: [&str; 8] = ["shipping", "billing", "home", "work", "mobile", "fax", "pager", "webauthn"];
const LABELABLE: [&str; 7] = ["button", "input", "meter", "output", "progress", "select", "textarea"];
const NATIVE_FIELDS: [&str; 3] = ["input", "textarea", "select"];

/// One node of a `DOM.getDocument` result (`CdpDomNode`).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpDomNode {
    /// Backend DOM node id.
    pub backend_node_id: i64,
    /// DOM nodeType (`1` = element).
    pub node_type: u32,
    /// Node name (e.g. `"INPUT"`).
    pub node_name: String,
    /// Lowercase local name, if present.
    #[serde(default)]
    pub local_name: Option<String>,
    /// Flat `[name, value, ...]` attribute list.
    #[serde(default)]
    pub attributes: Option<Vec<String>>,
    /// Child nodes.
    #[serde(default)]
    pub children: Option<Vec<CdpDomNode>>,
    /// Shadow root documents.
    #[serde(default)]
    pub shadow_roots: Option<Vec<CdpDomNode>>,
    /// Same-process iframe `contentDocument`.
    #[serde(default)]
    pub content_document: Option<Box<CdpDomNode>>,
    /// Pseudo elements (`::before`, `::after`, etc.).
    #[serde(default)]
    pub pseudo_elements: Option<Vec<CdpDomNode>>,
    /// Frame id on iframe/frame owners.
    #[serde(default)]
    pub frame_id: Option<String>,
}

/// CDP transport abstraction (`CdpPort`).
#[async_trait::async_trait]
pub trait CdpPort: Send + Sync {
    /// Send a CDP command and return its JSON result.
    async fn call(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String>;
}

/// Result of walking a pierced `DOM.getDocument` tree (`CredentialTreeScan`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialTreeScan {
    /// Backend node ids of sensitive fields in document order.
    pub sensitive: Vec<i64>,
    /// Subset of `sensitive` matched only because they were previously remembered.
    pub recalled: Vec<i64>,
    /// Backend node ids of frame/plugin elements with no readable `contentDocument`.
    pub opaque_frames: Vec<i64>,
}

/// One rendered sensitive field and its viewport box.
#[derive(Debug, Clone, PartialEq)]
pub struct SensitiveFieldBox {
    /// Backend DOM node id.
    pub backend_node_id: i64,
    /// Top-level CSS viewport rectangle.
    pub box_rect: CssRect,
}

/// Result of scanning sensitive field boxes (`SensitiveFieldBoxes`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SensitiveFieldBoxes {
    /// Rendered sensitive fields and their CSS boxes.
    pub fields: Vec<SensitiveFieldBox>,
    /// All sensitive field backend node ids (rendered or hidden).
    pub sensitive: Vec<i64>,
    /// Count of visible opaque frames intersecting the viewport.
    pub opaque_frames: usize,
}

fn attribute<'a>(attributes: Option<&'a [String]>, name: &str) -> Option<&'a str> {
    let attrs = attributes?;
    let mut i = 0;
    while i + 1 < attrs.len() {
        if attrs[i].eq_ignore_ascii_case(name) {
            return Some(attrs[i + 1].as_str());
        }
        i += 2;
    }
    None
}

/// Field tokens of an `autocomplete` attribute without `section-*` and detail scope tokens
/// (`autocompleteFieldTokens`).
pub fn autocomplete_field_tokens(value: Option<&str>) -> Vec<String> {
    let Some(v) = value else {
        return Vec::new();
    };
    v.to_ascii_lowercase()
        .split_whitespace()
        .filter(|tok| !tok.is_empty() && !tok.starts_with("section-") && !SCOPE_TOKENS.contains(tok))
        .map(str::to_owned)
        .collect()
}

/// Whether an element holds a password, one-time code, or payment card detail (`isSensitiveField`).
pub fn is_sensitive_field(local_or_node_name: &str, attributes: Option<&[String]>) -> bool {
    let name = local_or_node_name.to_ascii_lowercase();
    if name == "input" && attribute(attributes, "type").is_some_and(|t| t.trim().eq_ignore_ascii_case("password")) {
        return true;
    }
    autocomplete_field_tokens(attribute(attributes, "autocomplete"))
        .iter()
        .any(|tok| CREDENTIAL_TOKENS.contains(&tok.as_str()) || tok.starts_with("cc-"))
}

/// LRU memory of sensitive backend node ids per renderer process (`SensitiveFieldMemory`).
#[derive(Debug, Default)]
pub struct SensitiveFieldMemory {
    processes: IndexMap<i64, IndexSet<i64>>,
}

impl SensitiveFieldMemory {
    /// Create an empty memory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remembered sensitive backend node ids for `process_id`.
    pub fn of(&self, process_id: i64) -> HashSet<i64> {
        self.processes.get(&process_id).map(|s| s.iter().copied().collect()).unwrap_or_default()
    }

    /// Record `ids` as sensitive for `process_id`, enforcing LRU caps (512 fields / 4 processes).
    pub fn remember(&mut self, process_id: i64, ids: impl IntoIterator<Item = i64>) {
        let mut known = self.processes.shift_remove(&process_id).unwrap_or_default();
        for id in ids {
            known.shift_remove(&id);
            known.insert(id);
        }
        while known.len() > REMEMBERED_FIELDS {
            known.shift_remove_index(0);
        }
        self.processes.insert(process_id, known);
        while self.processes.len() > REMEMBERED_PROCESSES {
            self.processes.shift_remove_index(0);
        }
    }
}

/// Walk a pierced `DOM.getDocument` tree for sensitive fields and opaque frames (`scanCredentialTree`).
pub fn scan_credential_tree(root: &CdpDomNode, remembered: &HashSet<i64>) -> Result<CredentialTreeScan, String> {
    let mut scan = CredentialTreeScan::default();
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > MAX_NODES {
            return Err("The page is too large to check for password fields.".to_owned());
        }
        if node.node_type == ELEMENT_NODE {
            let name = node.local_name.as_deref().unwrap_or(&node.node_name).to_ascii_lowercase();
            if is_sensitive_field(&name, node.attributes.as_deref()) {
                scan.sensitive.push(node.backend_node_id);
            } else if remembered.contains(&node.backend_node_id) {
                scan.sensitive.push(node.backend_node_id);
                scan.recalled.push(node.backend_node_id);
            }
            if FRAME_ELEMENTS.contains(&name.as_str()) && node.content_document.is_none() {
                scan.opaque_frames.push(node.backend_node_id);
            }
        }
        let mut next: Vec<&CdpDomNode> = Vec::new();
        if let Some(roots) = &node.shadow_roots {
            next.extend(roots.iter());
        }
        if let Some(doc) = &node.content_document {
            next.push(doc.as_ref());
        }
        if let Some(children) = &node.children {
            next.extend(children.iter());
        }
        for child in next.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(scan)
}

/// Query `DOM.getDocument({ depth: -1, pierce: true })` and scan for sensitive fields (`scanSensitiveFields`).
pub async fn scan_sensitive_fields(
    port: &dyn CdpPort,
    remembered: &HashSet<i64>,
) -> Result<CredentialTreeScan, String> {
    let doc = port.call("DOM.getDocument", serde_json::json!({ "depth": -1, "pierce": true })).await?;
    let root_val = doc.get("root").ok_or_else(|| "The page's document could not be read.".to_owned())?;
    let root: CdpDomNode =
        serde_json::from_value(root_val.clone()).map_err(|_| "The page's document could not be read.".to_owned())?;
    scan_credential_tree(&root, remembered)
}

/// Backend node ids of sensitive fields (`sensitiveFieldIds`).
pub async fn sensitive_field_ids(port: &dyn CdpPort, remembered: &HashSet<i64>) -> Result<Vec<i64>, String> {
    Ok(scan_sensitive_fields(port, remembered).await?.sensitive)
}

/// Nodes whose accessible name, description, or value could read a sensitive field (`SensitiveFieldReach`).
#[derive(Debug, Clone, Default)]
pub struct SensitiveFieldReach {
    /// Sensitive field backend node ids.
    pub sensitive: HashSet<i64>,
    /// All backend node ids visited during the DOM read.
    pub known: HashSet<i64>,
    /// Nodes strictly inside a sensitive field.
    pub inside: HashSet<i64>,
    /// Node -> set of sensitive fields its accessible name can read.
    pub reads: BTreeMap<i64, HashSet<i64>>,
    /// Node -> set of sensitive fields inside it (inclusive).
    pub holds: BTreeMap<i64, HashSet<i64>>,
    /// Node -> target backend node ids of `aria-describedby`.
    pub described_by: BTreeMap<i64, Vec<i64>>,
    /// Sensitive non-native fields (e.g. contenteditable) named by their own contents.
    pub self_named: HashSet<i64>,
}

enum RefKind {
    Name,
    Description,
    For,
}

/// Compute sensitive field reachability over a pierced `DOM.getDocument` tree (`sensitiveFieldReach`).
pub fn sensitive_field_reach(root: &CdpDomNode, sensitive: HashSet<i64>) -> Result<SensitiveFieldReach, String> {
    let mut known = HashSet::new();
    let mut inside = HashSet::new();
    let mut self_named = HashSet::new();
    let mut parent_of: HashMap<i64, i64> = HashMap::new();
    let mut scope_of: HashMap<i64, i64> = HashMap::new();
    let mut host_of: HashMap<i64, i64> = HashMap::new();
    let mut ids: HashMap<i64, HashMap<String, i64>> = HashMap::new();
    let mut element_children: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut into: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut references: Vec<(i64, i64, String, RefKind)> = Vec::new();
    let mut labels = HashSet::new();
    let mut labelable = Vec::new();
    let mut slots = Vec::new();

    struct Frame<'a> {
        node: &'a CdpDomNode,
        parent: Option<i64>,
        scope: i64,
        under: bool,
    }

    let mut stack = vec![Frame { node: root, parent: None, scope: root.backend_node_id, under: false }];
    let mut visited = 0usize;
    while let Some(Frame { node, parent, scope, under }) = stack.pop() {
        visited += 1;
        if visited > MAX_NODES {
            return Err("The page is too large to check for password fields.".to_owned());
        }
        let id = node.backend_node_id;
        known.insert(id);
        if let Some(p) = parent {
            parent_of.insert(id, p);
            into.entry(id).or_default().push(p);
        }
        if under {
            inside.insert(id);
        }
        let is_elem = node.node_type == ELEMENT_NODE;
        if is_elem {
            let name = node.local_name.as_deref().unwrap_or(&node.node_name).to_ascii_lowercase();
            scope_of.insert(id, scope);
            if let Some(own) = attribute(node.attributes.as_deref(), "id")
                && !own.is_empty()
            {
                ids.entry(scope).or_default().entry(own.to_owned()).or_insert(id);
            }
            for (attr, kind) in [
                ("aria-labelledby", RefKind::Name),
                ("aria-owns", RefKind::Name),
                ("aria-describedby", RefKind::Description),
            ] {
                if let Some(v) = attribute(node.attributes.as_deref(), attr)
                    && !v.is_empty()
                {
                    references.push((id, scope, v.to_owned(), kind));
                }
            }
            if name == "label" {
                labels.insert(id);
                if let Some(target) = attribute(node.attributes.as_deref(), "for")
                    && !target.is_empty()
                {
                    references.push((id, scope, target.to_owned(), RefKind::For));
                }
            }
            if LABELABLE.contains(&name.as_str()) || name.contains('-') {
                labelable.push(id);
            }
            if name == "slot" {
                slots.push(id);
            }
            if sensitive.contains(&id) && !NATIVE_FIELDS.contains(&name.as_str()) {
                self_named.insert(id);
            }
            let elem_kids: Vec<i64> = node
                .children
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter(|c| c.node_type == ELEMENT_NODE)
                .map(|c| c.backend_node_id)
                .collect();
            element_children.insert(id, elem_kids);
        }
        let below = under || (is_elem && sensitive.contains(&id));
        let mut next: Vec<Frame<'_>> = Vec::new();
        if let Some(shadows) = &node.shadow_roots {
            for shadow in shadows {
                host_of.insert(shadow.backend_node_id, id);
                next.push(Frame { node: shadow, parent: Some(id), scope: shadow.backend_node_id, under: below });
            }
        }
        if let Some(doc) = &node.content_document {
            next.push(Frame { node: doc.as_ref(), parent: Some(id), scope: doc.backend_node_id, under: below });
        }
        if let Some(pseudos) = &node.pseudo_elements {
            for child in pseudos {
                next.push(Frame { node: child, parent: Some(id), scope, under: below });
            }
        }
        if let Some(children) = &node.children {
            for child in children {
                next.push(Frame { node: child, parent: Some(id), scope, under: below });
            }
        }
        for item in next.into_iter().rev() {
            stack.push(item);
        }
    }

    let mut described_by: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (from, scope, value, kind) in references {
        let scoped = ids.get(&scope);
        let mut target_set = IndexSet::new();
        for tok in value.split(' ').chain(value.split_whitespace()) {
            if !tok.is_empty()
                && let Some(&target) = scoped.and_then(|m| m.get(tok))
            {
                target_set.insert(target);
            }
        }
        let targets: Vec<i64> = target_set.into_iter().collect();
        match kind {
            RefKind::Description => {
                described_by.insert(from, targets);
            }
            RefKind::For => {
                for control in targets {
                    into.entry(from).or_default().push(control);
                }
            }
            RefKind::Name => {
                for target in targets {
                    into.entry(target).or_default().push(from);
                }
            }
        }
    }

    for control in labelable {
        let scope = scope_of.get(&control).copied();
        let mut cur = parent_of.get(&control).copied();
        while let Some(above) = cur {
            if scope_of.get(&above).copied() != scope {
                break;
            }
            if labels.contains(&above) {
                into.entry(above).or_default().push(control);
            }
            cur = parent_of.get(&above).copied();
        }
    }

    for slot in slots {
        if let Some(&scope) = scope_of.get(&slot)
            && let Some(&host) = host_of.get(&scope)
            && let Some(kids) = element_children.get(&host)
        {
            for &kid in kids {
                into.entry(kid).or_default().push(slot);
            }
        }
    }

    let mut reads: BTreeMap<i64, HashSet<i64>> = BTreeMap::new();
    let mut holds: BTreeMap<i64, HashSet<i64>> = BTreeMap::new();
    for &field in &sensitive {
        if !known.contains(&field) {
            continue;
        }
        let mut cur = Some(field);
        while let Some(node) = cur {
            holds.entry(node).or_default().insert(field);
            cur = parent_of.get(&node).copied();
        }
        let mut queue = vec![field];
        let mut seen = HashSet::new();
        while let Some(node) = queue.pop() {
            if !seen.insert(node) {
                continue;
            }
            reads.entry(node).or_default().insert(field);
            if let Some(parents) = into.get(&node) {
                queue.extend(parents.iter().copied());
            }
        }
    }

    Ok(SensitiveFieldReach { sensitive, known, inside, reads, holds, described_by, self_named })
}

/// Scan sensitive fields and compute reach from one `DOM.getDocument` call (`scanSensitiveFieldReach`).
pub async fn scan_sensitive_field_reach(
    port: &dyn CdpPort,
    remembered: &HashSet<i64>,
    also: &[i64],
) -> Result<SensitiveFieldReach, String> {
    let doc = port.call("DOM.getDocument", serde_json::json!({ "depth": -1, "pierce": true })).await?;
    let root_val = doc.get("root").ok_or_else(|| "The page's document could not be read.".to_owned())?;
    let root: CdpDomNode =
        serde_json::from_value(root_val.clone()).map_err(|_| "The page's document could not be read.".to_owned())?;
    let scan = scan_credential_tree(&root, remembered)?;
    let mut all: HashSet<i64> = scan.sensitive.into_iter().collect();
    all.extend(also.iter().copied());
    sensitive_field_reach(&root, all)
}

/// Bounding rectangle of DevTools quads (`quadsBounds`).
pub fn quads_bounds(quads: &[Vec<f64>]) -> Option<CssRect> {
    let mut left = f64::INFINITY;
    let mut top = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for quad in quads {
        let mut i = 0;
        while i + 1 < quad.len() {
            let x = quad[i];
            let y = quad[i + 1];
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
            i += 2;
        }
    }
    if right > left && bottom > top {
        Some(CssRect { x: left, y: top, width: right - left, height: bottom - top })
    } else {
        None
    }
}

fn intersects_viewport(rect: CssRect, viewport_width: f64, viewport_height: f64) -> bool {
    rect.x < viewport_width && rect.y < viewport_height && rect.x + rect.width > 0.0 && rect.y + rect.height > 0.0
}

async fn node_bounds(port: &dyn CdpPort, backend_node_id: i64) -> Option<CssRect> {
    if let Ok(res) = port.call("DOM.getContentQuads", serde_json::json!({ "backendNodeId": backend_node_id })).await
        && let Some(quads_val) = res.get("quads")
        && let Ok(quads) = serde_json::from_value::<Vec<Vec<f64>>>(quads_val.clone())
        && let Some(bounds) = quads_bounds(&quads)
    {
        return Some(bounds);
    }
    if let Ok(res) = port.call("DOM.getBoxModel", serde_json::json!({ "backendNodeId": backend_node_id })).await
        && let Some(border_val) = res.pointer("/model/border")
        && let Ok(border) = serde_json::from_value::<Vec<f64>>(border_val.clone())
    {
        return quads_bounds(&[border]);
    }
    None
}

/// Read every sensitive field's bounding box and count visible opaque frames (`sensitiveFieldBoxes`).
pub async fn sensitive_field_boxes(
    port: &dyn CdpPort,
    viewport_width: f64,
    viewport_height: f64,
    remembered: &HashSet<i64>,
) -> Result<SensitiveFieldBoxes, String> {
    let scan = scan_sensitive_fields(port, remembered).await?;
    let mut fields = Vec::new();
    for &backend_node_id in &scan.sensitive {
        if let Some(box_rect) = node_bounds(port, backend_node_id).await {
            fields.push(SensitiveFieldBox { backend_node_id, box_rect });
        }
    }
    let mut opaque_frames = 0usize;
    for &backend_node_id in &scan.opaque_frames {
        if let Some(bounds) = node_bounds(port, backend_node_id).await
            && intersects_viewport(bounds, viewport_width, viewport_height)
        {
            opaque_frames += 1;
        }
    }
    Ok(SensitiveFieldBoxes { fields, sensitive: scan.sensitive, opaque_frames })
}
