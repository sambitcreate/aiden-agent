//! Consistency check results (`renderer/shared/design-canvas/consistency.ts`): merging per-frame
//! scan groups, judging against each frame's or app root's token set, and formatting announcements.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::code_drift::CodeDrift;
use crate::design_tokens::{
    Judgement, OffScaleNearest, ScanExample, ScanGroup, ScanProperty, TokenClass, TokenSet, TokenSource, judge_color,
    judge_length, scan_px, token_color_to_hex, token_sources_line,
};
use crate::schema::DesignRect;

/// Bounds for consistency checks (`CONSISTENCY_LIMITS`).
pub struct ConsistencyLimits;

impl ConsistencyLimits {
    /// Maximum frames scanned per check.
    pub const FRAMES: usize = 12;
    /// Maximum concurrent frame scans.
    pub const CONCURRENT: usize = 4;
    /// Maximum off-scale groups kept.
    pub const GROUPS: usize = 80;
    /// Maximum code drifts kept.
    pub const DRIFTS: usize = 40;
    /// Maximum example elements kept per off-scale group.
    pub const EXAMPLES: usize = 3;
}

/// One scanned frame's input to [`consistency_results`].
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedFrame {
    /// Canvas frame ID.
    pub frame_id: String,
    /// App root path.
    pub app_root: String,
    /// Canvas route string.
    pub route: String,
    /// Frame title.
    pub title: String,
    /// Scanned style groups.
    pub groups: Vec<ScanGroup>,
    /// Whether the page scan hit its own caps.
    pub truncated: bool,
    /// Optional per-frame token set (overrides the app root's token set).
    pub token_set: Option<TokenSet>,
}

/// Why a frame was skipped during a consistency check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkippedReason {
    /// Frame is not live.
    NotLive,
    /// Frame is zoomed out too far.
    ZoomedOut,
    /// Dev server is stopped.
    Stopped,
    /// Frame is in an error state.
    Error,
    /// Over the 12-frame limit.
    OverLimit,
    /// Bridge did not reply in time.
    NoReply,
    /// Not an app frame.
    NotApp,
}

/// One skipped frame in a consistency check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedFrame {
    /// Frame ID.
    pub frame_id: String,
    /// Frame title.
    pub title: String,
    /// Skip reason.
    pub reason: SkippedReason,
}

/// An example element within an [`OffScaleGroup`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OffScaleExample {
    /// CSS selector.
    pub selector: String,
    /// Lowercase tag name.
    pub tag: String,
    /// Text preview.
    pub text: String,
    /// Document rect.
    pub rect: DesignRect,
    /// Frame ID where the element appeared.
    pub frame_id: String,
    /// Route of that frame.
    pub route: String,
}

impl OffScaleExample {
    fn from_scan(example: &ScanExample, frame_id: &str, route: &str) -> Self {
        Self {
            selector: example.selector.clone(),
            tag: example.tag.clone(),
            text: example.text.clone(),
            rect: example.rect,
            frame_id: frame_id.to_owned(),
            route: route.to_owned(),
        }
    }
}

/// One merged off-scale value group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OffScaleGroup {
    /// App root path.
    pub app_root: String,
    /// Scanned CSS property.
    pub property: ScanProperty,
    /// Computed value string.
    pub value: String,
    /// Total occurrences across frames with the same judgement.
    pub count: u64,
    /// Token source that judged this group.
    pub source: TokenSource,
    /// Nearest token on the scale, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearest: Option<OffScaleNearest>,
    /// Up to 3 example elements.
    pub examples: Vec<OffScaleExample>,
}

/// Code drift annotated with its app root and `DESIGN.md` path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsistencyDrift {
    /// Token path.
    pub token: String,
    /// `DESIGN.md` value.
    pub design_value: String,
    /// CSS custom property name.
    pub css_var: String,
    /// Live value reported by the page.
    pub live_value: String,
    /// Frame IDs where the drift was seen.
    pub frames: Vec<String>,
    /// App root path.
    pub app_root: String,
    /// Path to `DESIGN.md`.
    pub design_md_path: String,
}

/// Per-app-root drift input passed to [`consistency_results`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRootDrifts {
    /// `DESIGN.md` path.
    pub path: String,
    /// Drifts for this app root.
    pub drifts: Vec<CodeDrift>,
    /// Count of `DESIGN.md` tokens not defined as CSS variables on the page.
    pub not_as_variables: usize,
}

/// Input to [`consistency_results`].
pub struct ConsistencyInput<'a> {
    /// Checked frames.
    pub frames: &'a [CheckedFrame],
    /// Skipped frames.
    pub skipped: &'a [SkippedFrame],
    /// Per-app-root fallback token sets (insertion order preserved).
    pub token_sets: &'a IndexMap<String, TokenSet>,
    /// Per-app-root code drifts (insertion order preserved).
    pub drifts: &'a IndexMap<String, AppRootDrifts>,
    /// Timestamp in ms.
    pub now: i64,
}

/// Aggregated results of a consistency check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsistencyResults {
    /// Timestamp in ms.
    pub checked_at: i64,
    /// Number of checked frames.
    pub checked: usize,
    /// Skipped frames.
    pub skipped: Vec<SkippedFrame>,
    /// Off-scale groups, sorted descending by count and capped at 80.
    pub groups: Vec<OffScaleGroup>,
    /// Code drifts across app roots, capped at 40.
    pub drifts: Vec<ConsistencyDrift>,
    /// Total tokens not defined as CSS variables.
    pub not_as_variables: usize,
    /// True if any scan or result list hit a cap.
    pub truncated: bool,
    /// Human-readable token source summary.
    pub sources: String,
    /// Map of checked `frame_id -> route`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_routes: Option<IndexMap<String, String>>,
}

fn judge(property: ScanProperty, value: &str, set: &TokenSet) -> Option<(Judgement, TokenSource)> {
    let cls = property.token_class();
    let scale = set.scales.get(cls);
    if cls == TokenClass::Color {
        let hex = token_color_to_hex(value)?;
        return Some((judge_color(&hex, scale), scale.source));
    }
    let px = scan_px(value)?;
    Some((judge_length(px, scale), scale.source))
}

/// An off-scale group's identity: where, what, and how it was judged.
pub fn off_scale_key(
    app_root: &str,
    property: ScanProperty,
    value: &str,
    source: TokenSource,
    nearest: Option<&OffScaleNearest>,
) -> String {
    let source_str = match source {
        TokenSource::DesignMd => "design-md",
        TokenSource::CssVars => "css-vars",
        TokenSource::Frequency => "frequency",
        TokenSource::None => "none",
    };
    let n_name = nearest.map(|n| n.name.as_str()).unwrap_or("");
    let n_text = nearest.map(|n| n.text.as_str()).unwrap_or("");
    format!("{app_root}\0{}\0{value}\0{source_str}\0{n_name}\0{n_text}", property.as_str())
}

fn sources_of(sets: &IndexMap<String, TokenSet>) -> String {
    let lines: Vec<String> = sets
        .iter()
        .map(
            |(root, set)| {
                if sets.len() > 1 { format!("{root}: {}", token_sources_line(set)) } else { token_sources_line(set) }
            },
        )
        .collect();
    lines.join("; ")
}

/// Merge, judge, sort by count, and cap a consistency check's results.
pub fn consistency_results(input: ConsistencyInput<'_>) -> ConsistencyResults {
    let mut merged: IndexMap<String, OffScaleGroup> = IndexMap::new();
    let mut truncated = false;

    for frame in input.frames {
        if frame.truncated {
            truncated = true;
        }
        let Some(set) = frame.token_set.as_ref().or_else(|| input.token_sets.get(&frame.app_root)) else {
            continue;
        };
        for group in &frame.groups {
            let Some((judgement, source)) = judge(group.property, &group.value, set) else {
                continue;
            };
            let Judgement::Off { nearest, .. } = judgement else {
                continue;
            };
            let nearest = nearest.map(|n| OffScaleNearest { name: n.name, text: n.text });
            let key = off_scale_key(&frame.app_root, group.property, &group.value, source, nearest.as_ref());
            let entry = merged.entry(key).or_insert_with(|| OffScaleGroup {
                app_root: frame.app_root.clone(),
                property: group.property,
                value: group.value.clone(),
                count: 0,
                source,
                nearest,
                examples: Vec::new(),
            });
            entry.count = entry.count.saturating_add(group.count);
            for example in &group.examples {
                if entry.examples.len() >= ConsistencyLimits::EXAMPLES {
                    break;
                }
                entry.examples.push(OffScaleExample::from_scan(example, &frame.frame_id, &frame.route));
            }
        }
    }

    let mut off_scale: Vec<OffScaleGroup> = merged.into_values().collect();
    off_scale.sort_by_key(|a| std::cmp::Reverse(a.count));
    if off_scale.len() > ConsistencyLimits::GROUPS {
        truncated = true;
        off_scale.truncate(ConsistencyLimits::GROUPS);
    }

    let mut drifts = Vec::new();
    let mut not_as_variables = 0usize;
    for (app_root, entry) in input.drifts {
        not_as_variables = not_as_variables.saturating_add(entry.not_as_variables);
        for drift in &entry.drifts {
            drifts.push(ConsistencyDrift {
                token: drift.token.clone(),
                design_value: drift.design_value.clone(),
                css_var: drift.css_var.clone(),
                live_value: drift.live_value.clone(),
                frames: drift.frames.clone(),
                app_root: app_root.clone(),
                design_md_path: entry.path.clone(),
            });
        }
    }
    if drifts.len() > ConsistencyLimits::DRIFTS {
        truncated = true;
        drifts.truncate(ConsistencyLimits::DRIFTS);
    }

    let frame_routes: IndexMap<String, String> =
        input.frames.iter().map(|f| (f.frame_id.clone(), f.route.clone())).collect();

    ConsistencyResults {
        checked_at: input.now,
        checked: input.frames.len(),
        skipped: input.skipped.to_vec(),
        groups: off_scale,
        drifts,
        not_as_variables,
        truncated,
        sources: sources_of(input.token_sets),
        frame_routes: Some(frame_routes),
    }
}

/// What `design_drift_checked` counts: off-scale groups plus code drifts.
pub fn drift_count(results: &ConsistencyResults) -> usize {
    results.groups.len() + results.drifts.len()
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The polite announcement when a consistency check completes.
pub fn consistency_announcement(results: &ConsistencyResults) -> String {
    if results.checked == 0 {
        return "Consistency: No frames could be checked.".to_owned();
    }
    let frames = plural(results.checked, "frame", "frames");
    if drift_count(results) == 0 {
        return format!("Consistency: No problems found on {frames}.");
    }
    format!(
        "Consistency: {} and {} on {frames}.",
        plural(results.groups.len(), "off-scale value", "off-scale values"),
        plural(results.drifts.len(), "drift", "drifts")
    )
}
