//! On-demand design guidance for inline visuals (`main/services/generative-ui-guide.ts`).

use crate::aiden_ui::catalog::{AIDEN_UI_ICONS, ChildrenPolicy, PropKind, catalog_entry, catalog_list_item};
use crate::aiden_ui::types::AIDEN_UI_LIMITS;

/// `GENERATIVE_UI_GUIDE_MODULES`.
pub const GENERATIVE_UI_GUIDE_MODULES: [&str; 5] = ["catalog", "design", "html", "charts", "interactive"];

/// `AIDEN_UI_GUIDE_EXAMPLE`.
pub const AIDEN_UI_GUIDE_EXAMPLE: &str = r#"<Visual title="Q3 revenue" state={{metric: "revenue"}}>
  <Row>
    <Stat label="Total" value={$data.totals[$metric]} format={$metric == "revenue" ? "currency" : "percent"} />
    <Stat label="Regions" value={len($data.rows)} />
  </Row>
  <Segmented bind="metric" label="Metric" options={[{value:"revenue",label:"Revenue"},{value:"margin",label:"Margin"}]} />
  <Chart kind="bar" data={$data.rows} x="region" y={$metric} label="By region" />
  <List>
    <Each in={sort($data.rows, "revenue", "desc")} as="row">
      <ListRow title={$row.region} meta={fmt($row.revenue, "currency")} action={sendPrompt("Break down " + $row.region + " by month")} />
    </Each>
  </List>
  <Data name="data">{"totals": {"revenue": 6930, "margin": 0.31}, "rows": [{"region": "EMEA", "revenue": 2400, "margin": 0.28}, {"region": "AMER", "revenue": 3100, "margin": 0.35}]}</Data>
</Visual>"#;

/// `isGenerativeUiGuideModule`.
pub fn is_generative_ui_guide_module(value: &str) -> bool {
    GENERATIVE_UI_GUIDE_MODULES.contains(&value)
}

const ALL_CATALOG_COMPONENTS: [&str; 47] = [
    "Visual",
    "Stack",
    "Row",
    "Grid",
    "Card",
    "Section",
    "Separator",
    "Spacer",
    "Text",
    "Heading",
    "Markdown",
    "Code",
    "Math",
    "Kbd",
    "Stat",
    "Table",
    "KeyValue",
    "List",
    "ListRow",
    "Badge",
    "Callout",
    "Progress",
    "Meter",
    "Checklist",
    "Timeline",
    "Image",
    "Icon",
    "LinkCard",
    "Chart",
    "BarList",
    "Heatmap",
    "Sparkline",
    "Segmented",
    "Tabs",
    "Switch",
    "Checkbox",
    "RadioGroup",
    "Select",
    "Slider",
    "TextInput",
    "Button",
    "ButtonGroup",
    "Disclosure",
    "Tooltip",
    "Each",
    "If",
    "Data",
];

fn describe_kind(kind: PropKind, list: Option<&str>) -> String {
    if let Some(item) = list {
        return format!("list of {item}");
    }
    match kind {
        PropKind::String => "string".to_owned(),
        PropKind::Number => "number".to_owned(),
        PropKind::Boolean => "boolean".to_owned(),
        PropKind::Any => "any".to_owned(),
        PropKind::Action => "action".to_owned(),
        PropKind::Icon => "icon".to_owned(),
        PropKind::StateKey => "state key".to_owned(),
        PropKind::Enum(vals) => vals.join("|"),
    }
}

fn catalog_reference() -> String {
    let mut lines = Vec::new();
    for name in ALL_CATALOG_COMPONENTS {
        let Some(entry) = catalog_entry(name) else { continue };
        let props: Vec<String> = entry
            .props
            .iter()
            .map(|(p, k)| format!("{p}: {}", describe_kind(*k, catalog_list_item(name, p))))
            .collect();
        let props_str = if props.is_empty() { "no props".to_owned() } else { props.join(", ") };
        let children = match entry.children {
            ChildrenPolicy::Nodes => "components",
            ChildrenPolicy::Text => "text",
            ChildrenPolicy::None => "no children",
        };
        lines.push(format!("- `{name}` — {props_str}; {children}"));
    }
    lines.join("\n")
}

fn catalog_guide(inline_visuals: bool) -> String {
    let mut lines = Vec::new();
    lines.push(if inline_visuals {
        "## Aiden UI catalog (render_ui)".to_owned()
    } else {
        "## Aiden UI Markup".to_owned()
    });
    if inline_visuals {
        lines.push(
            "- Prefer `render_ui`: it draws with Aiden's own components, looks native, follows the theme, and works without scripts. Use `render_artifact` only for custom drawing or scripting (canvas, simulations, 3D, Plotly)."
                .to_owned(),
        );
    }
    lines.push(
        r#"- Start with `<Visual title="…">`. Elements are JSX-like and must come from the catalog below. HTML elements, `className`, `style`, and `on…` handlers are dropped and reported back to you."#
            .to_owned(),
    );
    lines.push(
        r#"- Prop values: `"text"`, `{3}`, `{true}`, a bare flag (`stacked`), `{expression}`, or a constant literal like `{[{value:"a",label:"A"}]}`."#
            .to_owned(),
    );
    lines.push(format!(
        r#"- Data: put JSON in `<Data name="data">{{…}}</Data>` and read it as `$data`. It holds up to {} KiB. Keep numbers in data and let the components format them."#,
        AIDEN_UI_LIMITS.data_bytes / 1024
    ));
    lines.push(
        r#"- Expressions: `$name`, `$a.b`, `$a[$key]`, literals, `+` (adds numbers, joins text), `== != < <= > >=`, `&& || !`, `test ? a : b`, and `fmt(value, "currency"|"percent"|"number"|"date")`, `len(x)`, `sum(list, "field")`, `max(list, "field")`, `min(…)`, `round(x, digits)`, `filter(list, "field", value)`, `sort(list, "field", "asc"|"desc")`. There is no `-`, `*`, `/`, method call, or arrow function: precompute values into data."#
            .to_owned(),
    );
    lines.push(
        r#"- Local state: declare keys in `<Visual state={{tab: "a"}}>`, bind inputs with `bind="tab"`, and change state with `action={setState("tab", "b")}`. Show parts conditionally with `<If test={$tab == "a"}>` and repeat with `<Each in={$data.rows} as="row">…{$row.name}…</Each>`."#
            .to_owned(),
    );
    if inline_visuals {
        lines.push(
            r#"- Actions: `sendPrompt("…")` sends a visible follow-up message as the user (phrase it as their message), `setState`, `openUrl("https://…")` (Aiden asks before opening), `copy("…")`."#
                .to_owned(),
        );
        lines.push(
            r#"- Width: `layout` defaults to the reading column (about 690px); pass `layout: "wide"` (before `markup`) to span the chat pane for dashboards and wide tables. Everything reflows with the window."#
                .to_owned(),
        );
        lines.push(
            "- Keep it compact, sentence case, and keep the takeaway in your prose too. Repairs Aiden made come back in the tool result: if one changed what you meant, redraw with the same title, which replaces the visual in place. For a small fix, redraw with edits (exact { old, new } replacements of the markup you last drew) instead of the whole markup."
                .to_owned(),
        );
    } else {
        lines.push(
            r#"- Actions: `sendPrompt("…")` asks Aiden in the chat beside the page (phrase it as the person's message), `compose("…")` puts text in the composer for the person to edit and send, `run("actionName", value…)` runs one of the page's declared actions, `setState`, `openUrl("https://…")` (Aiden asks before opening), `copy("…")`."#
                .to_owned(),
        );
        lines.push(
            r#"- Width: a page is a reading column by default; pass `layout: "wide"` to workspace_artifact for dashboards and wide tables. Everything reflows with the window."#
                .to_owned(),
        );
        lines.push(
            "- Keep it compact and sentence case. Repairs Aiden made come back in the tool result: if one changed what you meant, save the page again with workspace_artifact operation update and the page's id."
                .to_owned(),
        );
    }
    lines.push(String::new());
    lines.push("Components:".to_owned());
    lines.push(catalog_reference());
    lines.push(String::new());
    lines.push(format!("Icons (`icon=\"…\"` / `<Icon name=\"…\">`): {}.", AIDEN_UI_ICONS.join(", ")));
    lines.push(String::new());
    lines.push("Example:".to_owned());
    lines.push("```".to_owned());
    lines.push(AIDEN_UI_GUIDE_EXAMPLE.to_owned());
    lines.push("```".to_owned());
    lines.join("\n")
}

const DESIGN_MODULE: &str = r#"## Design
- Visuals render inside your reply in the Aiden Agent chat, on a transparent background, and their height follows their content (up to 1600px). Do not add an outer border, shadow, page background, or a heading that repeats the title (the title is shown under the visual).
- Width: by default a visual fills the reading column (about 690px, narrower in small windows). Pass `layout: "wide"` (before `html`, so the draft streams at the right width) to span the chat pane instead (up to about 1280px) for dashboards, UI mockups, multi-panel layouts, and wide tables. Width follows the window in both, so lay out with flex/grid and percentages, never a fixed page width, and cap text line lengths yourself in wide visuals.
- Use Aiden's kit classes so the visual matches the app: `.aiden-card` (borderless surface), `.aiden-stack` / `.aiden-row` / `.aiden-grid` (layout), `.aiden-stat` with `.aiden-stat-label` and `.aiden-stat-value`, `.aiden-table`, `.aiden-badge` (neutral) or `.aiden-badge[data-color=green|red|blue|warning]`, `.aiden-callout[data-color=…]`, `.aiden-btn` (neutral) or `.aiden-btn[data-variant=accent|muted|transparent|destructive]`, `.aiden-tabs` with `[role=tab][aria-selected]`, `.aiden-input`, `.aiden-muted`.
- Use theme tokens instead of hard-coded colors: `var(--text-primary)`, `var(--text-secondary)`, `var(--surface-well)`, `var(--accent)`, `var(--status-green)` and their `-surface` fills, `var(--chart-1)` … `var(--chart-8)` for series. They follow light and dark mode live.
- Keep it compact (usually under ~600px tall), use sentence case, and never put essential information only in color."#;

const HTML_MODULE: &str = r#"## HTML structure
- Send an HTML fragment, not a full page: one root element, then an inline `<style>`, the markup, and an inline `<script>` last.
- No network: no CDN scripts, fonts, images, or fetch calls. Chart.js (`Chart`), Plotly (`Plotly`), and KaTeX (`katex`) are already loaded.
- Aiden provides `window.aiden`. Do not declare `aiden` yourself (no `const aiden` / `let aiden`); call `window.aiden.sendPrompt(text)`, `window.aiden.theme()`, or `window.aiden.series()` directly.
- Redraw custom canvases on `window.addEventListener("aiden:themechange", …)`."#;

const CHARTS_MODULE: &str = r#"## Charts
- Chart.js is preconfigured with Aiden's text, grid, and font colors. Color datasets from `aiden.series()` (eight categorical colors) — never from status colors.
- Colors taken directly from `aiden.series()` are recolored automatically when the theme changes. Colors derived from them (for example with added transparency) or drawn on custom canvases must be recomputed in a `window.addEventListener("aiden:themechange", …)` handler, then `chart.update()`.
- Put the canvas in a container with an explicit height and use `responsive: true, maintainAspectRatio: false`.
- Prefer bar/line/area/doughnut in Chart.js; use Plotly for 3D, statistical, or scientific plots; KaTeX for math.
- Label axes and units, and keep the key number visible as text (for example a `.aiden-stat`) beside the chart."#;

const INTERACTIVE_MODULE: &str = r#"## Interactivity
- Keep local state in plain JavaScript variables; tabs, toggles, sliders, and filters should update the visual without asking the model.
- When a control should ask a follow-up question, call `window.aiden.sendPrompt("…")` from a click handler. Aiden shows the text under the visual for the user to confirm before it is sent, so phrase it as the message the user would send. Never call it on load or from a timer.
- Every control needs a visible label and keyboard support; buttons must be `<button>` elements."#;

/// `generativeUiGuide`.
pub fn generative_ui_guide(modules: &[&str], inline_visuals: bool) -> String {
    let mut parts = Vec::new();
    for m in GENERATIVE_UI_GUIDE_MODULES {
        if !modules.contains(&m) {
            continue;
        }
        match m {
            "catalog" => parts.push(catalog_guide(inline_visuals)),
            "design" => parts.push(DESIGN_MODULE.to_owned()),
            "html" => parts.push(HTML_MODULE.to_owned()),
            "charts" => parts.push(CHARTS_MODULE.to_owned()),
            "interactive" => parts.push(INTERACTIVE_MODULE.to_owned()),
            _ => {}
        }
    }
    parts.join("\n\n")
}

/// Metadata for a single `visualize_guide` load note.
#[derive(Debug, Clone)]
pub struct VisualizeGuideLoadNote {
    /// Deduplication key.
    pub key: String,
    /// Shared heading.
    pub heading: String,
    /// Module name.
    pub module: &'static str,
    /// Whether inline visuals are enabled.
    pub inline_visuals: bool,
}

impl VisualizeGuideLoadNote {
    /// Render the note text.
    pub fn render(&self) -> String {
        generative_ui_guide(&[self.module], self.inline_visuals)
    }
}

/// `visualizeGuideLoadNotes`.
pub fn visualize_guide_load_notes(modules: &[&str], inline_visuals: bool) -> Vec<VisualizeGuideLoadNote> {
    let mut notes = Vec::new();
    for m in GENERATIVE_UI_GUIDE_MODULES {
        if !modules.contains(&m) {
            continue;
        }
        let suffix = if m == "catalog" && !inline_visuals { "pages" } else { "visuals" };
        notes.push(VisualizeGuideLoadNote {
            key: format!("visualize_guide:{m}:{suffix}"),
            heading: "Their guide follows. You have read it now, so do not call visualize_guide for these parts."
                .to_owned(),
            module: m,
            inline_visuals,
        });
    }
    notes
}
