//! Aiden UI component catalog (`renderer/shared/aiden-ui/catalog.ts`).

/// Kind of prop accepted by a catalog component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropKind {
    /// String value.
    String,
    /// Numeric value.
    Number,
    /// Boolean value.
    Boolean,
    /// Any value.
    Any,
    /// Action expression (`sendPrompt`, `setState`, `openUrl`, `copy`, ...).
    Action,
    /// Lucide icon name from `AIDEN_UI_ICONS`.
    Icon,
    /// State key declared in `<Visual state={{...}}>`.
    StateKey,
    /// Closed enum of strings.
    Enum(&'static [&'static str]),
}

/// What children a component accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildrenPolicy {
    /// No children allowed.
    None,
    /// Text and inline elements (`Kbd`, `Badge`, `Icon`, `Math`).
    Text,
    /// Block/layout children.
    Nodes,
}

/// One catalog component entry.
#[derive(Debug, Clone, Copy)]
pub struct CatalogEntry {
    /// Allowed props.
    pub props: &'static [(&'static str, PropKind)],
    /// Child policy.
    pub children: ChildrenPolicy,
    /// Required prop names.
    pub required: &'static [&'static str],
}

impl CatalogEntry {
    /// Look up a prop's kind.
    pub fn prop_kind(&self, name: &str) -> Option<PropKind> {
        self.props.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
    }
}

const TONES: PropKind = PropKind::Enum(&["primary", "secondary", "tertiary"]);
const STATUS_COLORS: PropKind = PropKind::Enum(&["gray", "green", "red", "blue", "warning"]);
const ALIGN: PropKind = PropKind::Enum(&["start", "center", "end", "stretch"]);
const VALUE_FORMATS: PropKind = PropKind::Enum(&["number", "currency", "percent", "date", "text"]);
const JUSTIFY: PropKind = PropKind::Enum(&["start", "center", "end", "between"]);
const CARD_TONE: PropKind = PropKind::Enum(&["default", "accent", "green", "red", "warning"]);
const TEXT_SIZE: PropKind = PropKind::Enum(&["small", "regular", "large"]);
const TEXT_WEIGHT: PropKind = PropKind::Enum(&["regular", "strong"]);
const HEADING_LEVEL: PropKind = PropKind::Enum(&["1", "2", "3"]);
const CHART_KIND: PropKind = PropKind::Enum(&["bar", "line", "area", "pie", "donut", "scatter"]);
const BUTTON_VARIANT: PropKind = PropKind::Enum(&["accent", "filled", "muted", "transparent"]);

/// All catalog component names in definition order.
pub const AIDEN_UI_CATALOG_NAMES: [&str; 42] = [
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
];

/// Full catalog lookup (including `Disclosure`, `Tooltip`, `Each`, `If`, `Data`).
pub fn catalog_entry(name: &str) -> Option<CatalogEntry> {
    use ChildrenPolicy::{Nodes, None as NoChild, Text};
    use PropKind::{Action, Any, Boolean, Icon, Number, StateKey, String as Str};

    let entry = match name {
        "Visual" => CatalogEntry { props: &[("title", Str), ("state", Any)], children: Nodes, required: &[] },
        "Stack" => CatalogEntry { props: &[("gap", Number), ("align", ALIGN)], children: Nodes, required: &[] },
        "Row" => CatalogEntry {
            props: &[("gap", Number), ("align", ALIGN), ("wrap", Boolean), ("justify", JUSTIFY)],
            children: Nodes,
            required: &[],
        },
        "Grid" => CatalogEntry {
            props: &[("columns", Number), ("gap", Number), ("minWidth", Number)],
            children: Nodes,
            required: &[],
        },
        "Card" => CatalogEntry { props: &[("title", Str), ("tone", CARD_TONE)], children: Nodes, required: &[] },
        "Section" => CatalogEntry { props: &[("title", Str), ("description", Str)], children: Nodes, required: &[] },
        "Separator" => CatalogEntry { props: &[], children: NoChild, required: &[] },
        "Spacer" => CatalogEntry { props: &[("size", Number)], children: NoChild, required: &[] },
        "Text" => CatalogEntry {
            props: &[("tone", TONES), ("size", TEXT_SIZE), ("weight", TEXT_WEIGHT)],
            children: Text,
            required: &[],
        },
        "Heading" => CatalogEntry { props: &[("level", HEADING_LEVEL)], children: Text, required: &[] },
        "Markdown" => CatalogEntry { props: &[], children: Text, required: &[] },
        "Code" => CatalogEntry { props: &[("lang", Str)], children: Text, required: &[] },
        "Math" => CatalogEntry { props: &[("display", Boolean)], children: Text, required: &[] },
        "Kbd" => CatalogEntry { props: &[], children: Text, required: &[] },
        "Stat" => CatalogEntry {
            props: &[
                ("label", Str),
                ("value", Any),
                ("format", VALUE_FORMATS),
                ("trend", Number),
                ("caption", Str),
                ("currency", Str),
            ],
            children: NoChild,
            required: &["label", "value"],
        },
        "Table" => CatalogEntry {
            props: &[("rows", Any), ("columns", Any), ("caption", Str)],
            children: NoChild,
            required: &["rows"],
        },
        "KeyValue" => CatalogEntry { props: &[("items", Any)], children: NoChild, required: &["items"] },
        "List" => CatalogEntry { props: &[], children: Nodes, required: &[] },
        "ListRow" => CatalogEntry {
            props: &[("title", Str), ("description", Str), ("icon", Icon), ("meta", Str), ("action", Action)],
            children: NoChild,
            required: &["title"],
        },
        "Badge" => CatalogEntry { props: &[("color", STATUS_COLORS), ("icon", Icon)], children: Text, required: &[] },
        "Callout" => {
            CatalogEntry { props: &[("color", STATUS_COLORS), ("title", Str)], children: Nodes, required: &[] }
        }
        "Progress" => CatalogEntry {
            props: &[("value", Number), ("max", Number), ("label", Str)],
            children: NoChild,
            required: &["value"],
        },
        "Meter" => CatalogEntry {
            props: &[("value", Number), ("max", Number), ("label", Str), ("low", Number), ("high", Number)],
            children: NoChild,
            required: &["value"],
        },
        "Checklist" => CatalogEntry { props: &[("items", Any)], children: NoChild, required: &["items"] },
        "Timeline" => CatalogEntry { props: &[("items", Any)], children: NoChild, required: &["items"] },
        "Image" => CatalogEntry {
            props: &[("attachment", Str), ("alt", Str)],
            children: NoChild,
            required: &["attachment", "alt"],
        },
        "Icon" => CatalogEntry { props: &[("name", Icon), ("tone", TONES)], children: NoChild, required: &["name"] },
        "LinkCard" => CatalogEntry {
            props: &[("url", Str), ("title", Str), ("description", Str)],
            children: NoChild,
            required: &["url", "title"],
        },
        "Chart" => CatalogEntry {
            props: &[
                ("kind", CHART_KIND),
                ("data", Any),
                ("x", Str),
                ("y", Any),
                ("series", Any),
                ("height", Number),
                ("stacked", Boolean),
                ("format", VALUE_FORMATS),
                ("label", Str),
            ],
            children: NoChild,
            required: &["kind", "data"],
        },
        "BarList" => CatalogEntry {
            props: &[("items", Any), ("label", Str), ("value", Str), ("format", VALUE_FORMATS)],
            children: NoChild,
            required: &["items"],
        },
        "Heatmap" => CatalogEntry {
            props: &[("rows", Any), ("x", Str), ("y", Str), ("value", Str), ("label", Str)],
            children: NoChild,
            required: &["rows"],
        },
        "Sparkline" => CatalogEntry {
            props: &[("values", Any), ("height", Number), ("label", Str)],
            children: NoChild,
            required: &["values"],
        },
        "Segmented" | "Tabs" | "RadioGroup" | "Select" => CatalogEntry {
            props: &[("bind", StateKey), ("options", Any), ("label", Str)],
            children: NoChild,
            required: &["bind", "options"],
        },
        "Switch" | "Checkbox" => CatalogEntry {
            props: &[("bind", StateKey), ("label", Str)],
            children: NoChild,
            required: &["bind", "label"],
        },
        "Slider" => CatalogEntry {
            props: &[
                ("bind", StateKey),
                ("min", Number),
                ("max", Number),
                ("step", Number),
                ("label", Str),
                ("format", VALUE_FORMATS),
            ],
            children: NoChild,
            required: &["bind", "label"],
        },
        "TextInput" => CatalogEntry {
            props: &[("bind", StateKey), ("label", Str), ("placeholder", Str)],
            children: NoChild,
            required: &["bind", "label"],
        },
        "Button" => CatalogEntry {
            props: &[("variant", BUTTON_VARIANT), ("action", Action), ("icon", Icon)],
            children: Text,
            required: &["action"],
        },
        "ButtonGroup" => CatalogEntry { props: &[], children: Nodes, required: &[] },
        "Disclosure" => {
            CatalogEntry { props: &[("title", Str), ("open", Boolean)], children: Nodes, required: &["title"] }
        }
        "Tooltip" => CatalogEntry { props: &[("content", Str)], children: Nodes, required: &["content"] },
        "Each" => CatalogEntry { props: &[("in", Any), ("as", Str)], children: Nodes, required: &["in"] },
        "If" => CatalogEntry { props: &[("test", Any)], children: Nodes, required: &["test"] },
        "Data" => CatalogEntry { props: &[("name", Str)], children: Text, required: &["name"] },
        _ => return None,
    };
    Some(entry)
}

/// `AIDEN_UI_CATALOG[name].lists[prop].item`: what one item of a list prop looks like.
pub fn catalog_list_item(name: &str, prop: &str) -> Option<&'static str> {
    const OPTIONS: &str = "{value, label} or a plain value";
    Some(match (name, prop) {
        ("Table", "rows") => "{column: value}",
        ("Table", "columns") => "{key, label?, format?, align?}",
        ("KeyValue", "items") => "{label, value}",
        ("Checklist", "items") => "{label, done}",
        ("Timeline", "items") => "{title, time?, description?}",
        ("Chart", "data") => "{<x field>: label, <y field>: number}",
        ("BarList", "items") => "{label, value} (other field names via label= and value=)",
        ("Heatmap", "rows") => "{x, y, value} (other field names via x=, y= and value=)",
        ("Sparkline", "values") => "number",
        ("Segmented" | "Tabs" | "RadioGroup" | "Select", "options") => OPTIONS,
        _ => return None,
    })
}

/// `AIDEN_UI_ICONS`.
pub const AIDEN_UI_ICONS: [&str; 76] = [
    "activity",
    "alert-triangle",
    "archive",
    "arrow-down",
    "arrow-right",
    "arrow-up",
    "bar-chart",
    "battery",
    "book-open",
    "bug",
    "calendar",
    "camera",
    "check",
    "circle-alert",
    "circle-check",
    "circle-x",
    "clock",
    "cloud",
    "code",
    "coffee",
    "cpu",
    "credit-card",
    "database",
    "dollar-sign",
    "download",
    "file-text",
    "flag",
    "folder",
    "git-branch",
    "globe",
    "graduation-cap",
    "heart",
    "home",
    "image",
    "info",
    "leaf",
    "lightbulb",
    "line-chart",
    "link",
    "lock",
    "mail",
    "map-pin",
    "message-square",
    "minus",
    "moon",
    "music",
    "package",
    "phone",
    "pie-chart",
    "plus",
    "rocket",
    "search",
    "server",
    "settings",
    "shield",
    "shopping-cart",
    "sparkles",
    "star",
    "sun",
    "target",
    "terminal",
    "thumbs-down",
    "thumbs-up",
    "timer",
    "trending-down",
    "trending-up",
    "truck",
    "upload",
    "user",
    "users",
    "video",
    "wifi",
    "wrench",
    "x",
    "zap",
    "check",
];

/// `isAidenUiIcon`.
pub fn is_aiden_ui_icon(value: &str) -> bool {
    AIDEN_UI_ICONS.contains(&value)
}

/// `PRESERVE_WHITESPACE`.
pub fn preserves_whitespace(name: &str) -> bool {
    matches!(name, "Code" | "Markdown" | "Math" | "Data")
}
