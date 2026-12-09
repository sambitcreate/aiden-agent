//! Plain-text fallback rendering for native visuals (`renderer/shared/aiden-ui/fallback-text.ts`).

use serde_json::Value;

use crate::aiden_ui::evaluate::{AidenUiScope, display_string, evaluate, format_value, truthy};
use crate::aiden_ui::types::{AIDEN_UI_LIMITS, AidenUiNodeV1};

const MAX_TABLE_ROWS: usize = 20;
const WORK_BUDGET: usize = AIDEN_UI_LIMITS.nodes * 8;
const ITERATION_BUDGET: usize = AIDEN_UI_LIMITS.each_iterations * 4;
const MAX_PLAIN_CELL: usize = 40;
const MAX_SPARKLINE_VALUES: usize = 30;
const MAX_CHART_LABEL: usize = 120;
const MAX_PLAIN_ROW: usize = 400;

/// Options for fallback text rendering.
#[derive(Debug, Clone, Copy, Default)]
pub struct FallbackTextOptions {
    /// Print each chart's data as a table under its summary line.
    pub chart_tables: bool,
    /// Write table rows as `Label: value · ...` instead of Markdown pipes.
    pub plain_tables: bool,
}

struct FallbackLines {
    lines: Vec<String>,
    chart_tables: bool,
    plain_tables: bool,
    size: usize,
    work: usize,
    iterations: usize,
    prefix: String,
}

impl FallbackLines {
    fn new(options: FallbackTextOptions) -> Self {
        Self {
            lines: Vec::new(),
            chart_tables: options.chart_tables,
            plain_tables: options.plain_tables,
            size: 0,
            work: WORK_BUDGET,
            iterations: ITERATION_BUDGET,
            prefix: String::new(),
        }
    }

    fn full(&self) -> bool {
        self.size > AIDEN_UI_LIMITS.fallback_chars || self.work == 0
    }

    fn take(&mut self) -> bool {
        if self.full() {
            return false;
        }
        self.work -= 1;
        true
    }

    fn push(&mut self, line: &str) {
        if self.full() {
            return;
        }
        let combined = format!("{}{}", self.prefix, line);
        let text = clip_chars(&combined, AIDEN_UI_LIMITS.fallback_chars + 1);
        self.size += usize::from(!self.lines.is_empty()) + text.encode_utf16().count();
        self.lines.push(text);
    }

    fn quoted<F: FnOnce(&mut Self)>(&mut self, prefix: &str, f: F) {
        let outer = self.prefix.clone();
        self.prefix.push_str(prefix);
        f(self);
        self.prefix = outer;
    }
}

fn clip_chars(text: &str, max_utf16: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if count + len > max_utf16 {
            break;
        }
        out.push(ch);
        count += len;
    }
    out
}

fn is_invisible_in_cell(ch: char) -> bool {
    matches!(
        ch,
        '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
    )
}

fn clean_cell(text: &str, max: usize, escape_pipes: bool) -> String {
    let mut flat = String::new();
    let mut in_space = false;
    for ch in text.chars() {
        if is_invisible_in_cell(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !in_space {
                flat.push(' ');
            }
            in_space = true;
        } else {
            flat.push(ch);
            in_space = false;
        }
    }
    let flat = flat.trim();
    let chars: Vec<char> = flat.chars().collect();
    let clipped = if chars.len() > max {
        let mut s: String = chars[..max.saturating_sub(1)].iter().collect();
        s.push('…');
        s
    } else {
        flat.to_owned()
    };
    if escape_pipes { clipped.replace('|', "\\|") } else { clipped }
}

fn prop(node: &AidenUiNodeV1, name: &str, scope: &AidenUiScope) -> Option<Value> {
    let expr = node.p.as_ref()?.get(name)?.as_expr()?;
    evaluate(expr, scope)
}

fn formatted(value: Option<&Value>, format: Option<&str>, scope: &AidenUiScope) -> String {
    if let Some(fmt @ ("number" | "currency" | "percent" | "date")) = format {
        return format_value(value, fmt, scope.locale.as_deref(), "USD");
    }
    if matches!(value, Some(Value::Number(_))) && format != Some("text") {
        return format_value(value, "number", scope.locale.as_deref(), "USD");
    }
    display_string(value)
}

fn inline(node: &AidenUiNodeV1, scope: &AidenUiScope) -> String {
    if node.t == "#text" {
        return node.s.clone().unwrap_or_default();
    }
    if node.t == "#expr" {
        return node.e.as_ref().map_or_else(String::new, |e| display_string(evaluate(e, scope).as_ref()));
    }
    let mut out = String::new();
    if let Some(children) = &node.c {
        for child in children {
            out.push_str(&inline(child, scope));
        }
    }
    out
}

fn plain_row(labels: &[String], cells: &[String]) -> String {
    let parts: Vec<String> = cells
        .iter()
        .enumerate()
        .map(|(i, cell)| {
            let val = if cell.is_empty() { "—" } else { cell.as_str() };
            match labels.get(i) {
                Some(label) if !label.is_empty() => format!("{label}: {val}"),
                _ => val.to_owned(),
            }
        })
        .collect();
    let row = parts.join(" · ");
    let chars: Vec<char> = row.chars().collect();
    if chars.len() > MAX_PLAIN_ROW {
        let mut s: String = chars[..MAX_PLAIN_ROW - 1].iter().collect();
        s.push('…');
        s
    } else {
        row
    }
}

fn emit_table(rows: Option<&Value>, columns: Option<&Value>, scope: &AidenUiScope, out: &mut FallbackLines) {
    let Some(Value::Array(rows)) = rows else { return };
    if rows.is_empty() {
        return;
    }
    let col_list: Vec<(String, String, Option<String>)> = match columns {
        Some(Value::Array(cols)) if !cols.is_empty() => cols
            .iter()
            .map(|c| {
                let key = c.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
                let label = c.get("label").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&key).to_owned();
                let fmt = c.get("format").and_then(Value::as_str).map(str::to_owned);
                (key, label, fmt)
            })
            .collect(),
        _ => match rows[0].as_object() {
            Some(obj) => obj.keys().map(|k| (k.clone(), k.clone(), None)).collect(),
            None => Vec::new(),
        },
    };
    let labels: Vec<String> = if out.plain_tables {
        col_list.iter().map(|(_, label, _)| clean_cell(label, MAX_PLAIN_CELL, false)).collect()
    } else {
        let header: Vec<String> =
            col_list.iter().map(|(_, label, _)| clean_cell(label, AIDEN_UI_LIMITS.fallback_chars + 1, true)).collect();
        out.push(&format!("| {} |", header.join(" | ")));
        let dashes: Vec<&str> = col_list.iter().map(|_| "---").collect();
        out.push(&format!("| {} |", dashes.join(" | ")));
        Vec::new()
    };
    for row in rows.iter().take(MAX_TABLE_ROWS) {
        let mut cells = Vec::with_capacity(col_list.len());
        for (key, _, fmt) in &col_list {
            if !out.take() {
                return;
            }
            let val = formatted(row.get(key), fmt.as_deref(), scope);
            let cell = if out.plain_tables {
                clean_cell(&val, MAX_PLAIN_CELL, false)
            } else {
                clean_cell(&val, AIDEN_UI_LIMITS.fallback_chars + 1, true)
            };
            cells.push(cell);
        }
        if out.plain_tables {
            out.push(&plain_row(&labels, &cells));
        } else {
            out.push(&format!("| {} |", cells.join(" | ")));
        }
    }
    if rows.len() > MAX_TABLE_ROWS {
        out.push(&format!("({} more rows)", rows.len() - MAX_TABLE_ROWS));
    }
}

fn is_skipped(t: &str) -> bool {
    matches!(
        t,
        "Segmented"
            | "Tabs"
            | "Switch"
            | "Checkbox"
            | "RadioGroup"
            | "Select"
            | "Slider"
            | "TextInput"
            | "Separator"
            | "Spacer"
    )
}

fn emit_lines(node: &AidenUiNodeV1, scope: &AidenUiScope, out: &mut FallbackLines) {
    if !out.take() || is_skipped(&node.t) {
        return;
    }
    match node.t.as_str() {
        "#text" | "#expr" | "Text" | "Markdown" | "Code" | "Math" | "Kbd" | "Badge" => {
            let text = inline(node, scope);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(trimmed);
            }
        }
        "Heading" => {
            let level = prop(node, "level", scope)
                .as_ref()
                .and_then(|v| display_string(Some(v)).parse::<usize>().ok())
                .unwrap_or(2)
                .clamp(1, 3);
            let text = inline(node, scope);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(&format!("{} {trimmed}", "#".repeat(level)));
            }
        }
        "Stat" => {
            let label = display_string(prop(node, "label", scope).as_ref());
            let fmt = prop(node, "format", scope);
            let value = formatted(prop(node, "value", scope).as_ref(), fmt.as_ref().and_then(Value::as_str), scope);
            let caption = display_string(prop(node, "caption", scope).as_ref());
            if caption.is_empty() {
                out.push(&format!("{label}: {value}"));
            } else {
                out.push(&format!("{label}: {value} ({caption})"));
            }
        }
        "Table" => {
            let rows = prop(node, "rows", scope);
            let cols = prop(node, "columns", scope);
            emit_table(rows.as_ref(), cols.as_ref(), scope, out);
        }
        "KeyValue" => {
            if let Some(Value::Array(items)) = prop(node, "items", scope) {
                for item in &items {
                    if !out.take() {
                        return;
                    }
                    out.push(&format!("{}: {}", display_string(item.get("label")), display_string(item.get("value"))));
                }
            }
        }
        "ListRow" => {
            let title = display_string(prop(node, "title", scope).as_ref());
            let description = display_string(prop(node, "description", scope).as_ref());
            let meta = display_string(prop(node, "meta", scope).as_ref());
            let desc = if description.is_empty() { String::new() } else { format!(" — {description}") };
            let m = if meta.is_empty() { String::new() } else { format!(" ({meta})") };
            out.push(&format!("- {title}{desc}{m}"));
        }
        "Checklist" => {
            if let Some(Value::Array(items)) = prop(node, "items", scope) {
                for item in &items {
                    if !out.take() {
                        return;
                    }
                    let mark = if truthy(item.get("done")) { "x" } else { " " };
                    out.push(&format!("- [{mark}] {}", display_string(item.get("label"))));
                }
            }
        }
        "Timeline" => {
            if let Some(Value::Array(items)) = prop(node, "items", scope) {
                for item in &items {
                    if !out.take() {
                        return;
                    }
                    let time = display_string(item.get("time"));
                    let title = display_string(item.get("title"));
                    let description = display_string(item.get("description"));
                    let t = if time.is_empty() { String::new() } else { format!("{time}: ") };
                    let d = if description.is_empty() { String::new() } else { format!(" — {description}") };
                    out.push(&format!("- {t}{title}{d}"));
                }
            }
        }
        "Callout" => {
            let title = display_string(prop(node, "title", scope).as_ref());
            out.quoted("> ", |out| {
                if !title.is_empty() {
                    out.push(&title);
                }
                if let Some(children) = &node.c {
                    for child in children {
                        emit_lines(child, scope, out);
                    }
                }
            });
        }
        "Progress" | "Meter" => {
            let label = display_string(prop(node, "label", scope).as_ref());
            let value = display_string(prop(node, "value", scope).as_ref());
            let max = prop(node, "max", scope);
            let head = if label.is_empty() { node.t.as_str() } else { label.as_str() };
            if let Some(max_val) = max {
                out.push(&format!("{head}: {value} of {}", display_string(Some(&max_val))));
            } else {
                out.push(&format!("{head}: {value}"));
            }
        }
        "Chart" => {
            let data = prop(node, "data", scope);
            let label = clean_cell(&display_string(prop(node, "label", scope).as_ref()), MAX_CHART_LABEL, false);
            let kind = display_string(prop(node, "kind", scope).as_ref());
            let count = data.as_ref().and_then(Value::as_array).map_or(0, Vec::len);
            let head = if label.is_empty() { "Chart" } else { label.as_str() };
            let kind_str = if kind.is_empty() { "chart".to_owned() } else { format!("{kind} chart") };
            out.push(&format!("{head} ({kind_str}, {count} points)"));
            if out.chart_tables
                && let Some(Value::Array(rows)) = &data
                && !rows.is_empty()
            {
                let x = prop(node, "x", scope);
                let y = prop(node, "y", scope);
                let series = prop(node, "series", scope);
                let fmt = prop(node, "format", scope);
                let cols = chart_columns(rows, &kind, x.as_ref(), y.as_ref(), series.as_ref(), fmt.as_ref());
                emit_table(data.as_ref(), Some(&Value::Array(cols)), scope, out);
            }
        }
        "BarList" => {
            if let Some(Value::Array(items)) = prop(node, "items", scope) {
                let label_key = display_string(prop(node, "label", scope).as_ref());
                let label_key = if label_key.is_empty() { "label" } else { label_key.as_str() };
                let value_key = display_string(prop(node, "value", scope).as_ref());
                let value_key = if value_key.is_empty() { "value" } else { value_key.as_str() };
                let fmt = prop(node, "format", scope);
                for item in &items {
                    if !out.take() {
                        return;
                    }
                    let val = formatted(item.get(value_key), fmt.as_ref().and_then(Value::as_str), scope);
                    out.push(&format!("{}: {val}", display_string(item.get(label_key))));
                }
            }
        }
        "Sparkline" => {
            let label = clean_cell(&display_string(prop(node, "label", scope).as_ref()), MAX_CHART_LABEL, false);
            let values = prop(node, "values", scope);
            let numbers: Vec<f64> = values
                .as_ref()
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_f64().filter(|n| n.is_finite())).collect())
                .unwrap_or_default();
            if out.chart_tables && !numbers.is_empty() {
                let fmt_num = |n: f64| {
                    let v = serde_json::Number::from_f64(n).map(Value::Number);
                    format_value(v.as_ref(), "number", scope.locale.as_deref(), "USD")
                };
                let clipped = numbers.len() > MAX_SPARKLINE_VALUES + 2;
                let shown = if clipped {
                    let tail: Vec<String> =
                        numbers[numbers.len() - MAX_SPARKLINE_VALUES..].iter().map(|n| fmt_num(*n)).collect();
                    format!("{}, …, {}", fmt_num(numbers[0]), tail.join(", "))
                } else {
                    numbers.iter().map(|n| fmt_num(*n)).collect::<Vec<_>>().join(", ")
                };
                let count = if clipped { format!(", {} values", numbers.len()) } else { String::new() };
                let head = if label.is_empty() { "Trend" } else { label.as_str() };
                out.push(&format!("{head} (sparkline{count}): {shown}"));
            } else if !label.is_empty() {
                out.push(&format!("{label} (sparkline)"));
            }
        }
        "Heatmap" => {
            let label = clean_cell(&display_string(prop(node, "label", scope).as_ref()), MAX_CHART_LABEL, false);
            let rows = prop(node, "rows", scope);
            if out.chart_tables
                && let Some(Value::Array(rows)) = &rows
                && !rows.is_empty()
            {
                let head = if label.is_empty() { "Heatmap" } else { label.as_str() };
                out.push(&format!("{head} (heatmap, {} cells)", rows.len()));
                let field = |name: &str| {
                    let s = display_string(prop(node, name, scope).as_ref());
                    if s.is_empty() { name.to_owned() } else { s }
                };
                let (xk, yk, vk) = (field("x"), field("y"), field("value"));
                for row in rows.iter().take(MAX_TABLE_ROWS) {
                    if !out.take() {
                        return;
                    }
                    let mut parts = Vec::new();
                    for part in [row.get(&yk), row.get(&xk)] {
                        let c = clean_cell(&formatted(part, Some("text"), scope), MAX_PLAIN_CELL, false);
                        if !c.is_empty() {
                            parts.push(c);
                        }
                    }
                    let where_str = if parts.is_empty() { "—".to_owned() } else { parts.join(" · ") };
                    let val = clean_cell(&formatted(row.get(&vk), None, scope), MAX_PLAIN_CELL, false);
                    let val = if val.is_empty() { "—" } else { val.as_str() };
                    out.push(&format!("{where_str}: {val}"));
                }
                if rows.len() > MAX_TABLE_ROWS {
                    out.push(&format!("({} more cells)", rows.len() - MAX_TABLE_ROWS));
                }
            } else if !label.is_empty() {
                out.push(&format!("{label} (heatmap)"));
            }
        }
        "Button" => {
            let text = inline(node, scope);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(&format!("[{trimmed}]"));
            }
        }
        "Image" => {
            let alt = display_string(prop(node, "alt", scope).as_ref());
            out.push(&format!("[Image: {alt}]"));
        }
        "Icon" => {}
        "LinkCard" => {
            let title = display_string(prop(node, "title", scope).as_ref());
            let url = display_string(prop(node, "url", scope).as_ref());
            out.push(&format!("{title} ({url})"));
        }
        "Card" | "Section" | "Disclosure" => {
            let title = display_string(prop(node, "title", scope).as_ref());
            if !title.is_empty() {
                out.push(&format!("**{title}**"));
            }
            if let Some(children) = &node.c {
                for child in children {
                    emit_lines(child, scope, out);
                }
            }
        }
        "If" => {
            if truthy(prop(node, "test", scope).as_ref())
                && let Some(children) = &node.c
            {
                for child in children {
                    emit_lines(child, scope, out);
                }
            }
        }
        "Each" => {
            if let Some(Value::Array(list)) = prop(node, "in", scope) {
                let as_name = display_string(prop(node, "as", scope).as_ref());
                let name = if as_name.is_empty() { "item".to_owned() } else { as_name };
                for item in list.iter().take(AIDEN_UI_LIMITS.each_iterations) {
                    if out.iterations == 0 || out.full() {
                        break;
                    }
                    out.iterations -= 1;
                    let mut local = scope.clone();
                    local.vars.insert(name.clone(), item.clone());
                    if let Some(children) = &node.c {
                        for child in children {
                            emit_lines(child, &local, out);
                        }
                    }
                }
            }
        }
        _ => {
            if let Some(children) = &node.c {
                for child in children {
                    emit_lines(child, scope, out);
                }
            }
        }
    }
}

fn chart_columns(
    rows: &[Value],
    kind: &str,
    x: Option<&Value>,
    y: Option<&Value>,
    series: Option<&Value>,
    format: Option<&Value>,
) -> Vec<Value> {
    let first = rows.first().and_then(Value::as_object);
    let x_str = display_string(x);
    let x_key = if !x_str.is_empty() {
        x_str.clone()
    } else {
        first.and_then(|o| o.iter().find(|(_, v)| v.is_string()).map(|(k, _)| k.clone())).unwrap_or_default()
    };
    let all_numeric = kind == "scatter" && x_str.is_empty();
    let keys: Vec<(String, String)> = if all_numeric {
        first
            .map(|o| {
                o.iter().filter(|(k, v)| **k != x_key && v.is_number()).map(|(k, _)| (k.clone(), k.clone())).collect()
            })
            .unwrap_or_default()
    } else if let Some(Value::Array(arr)) = series
        && !arr.is_empty()
    {
        arr.iter()
            .map(|entry| {
                if let Some(s) = entry.as_str() {
                    (s.to_owned(), s.to_owned())
                } else {
                    let k = display_string(entry.get("key"));
                    let l = display_string(entry.get("label"));
                    let label = if l.is_empty() { k.clone() } else { l };
                    (k, label)
                }
            })
            .collect()
    } else if let Some(Value::Array(arr)) = y {
        arr.iter().filter_map(Value::as_str).map(|s| (s.to_owned(), s.to_owned())).collect()
    } else if let Some(Value::String(s)) = y
        && !s.is_empty()
    {
        vec![(s.clone(), s.clone())]
    } else {
        first
            .map(|o| {
                o.iter()
                    .filter(|(k, v)| **k != x_key && v.is_number())
                    .take(1)
                    .map(|(k, _)| (k.clone(), k.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut cols = Vec::new();
    if !x_key.is_empty() {
        cols.push(serde_json::json!({ "key": x_key, "label": x_key, "format": "text" }));
    }
    for (k, label) in keys.into_iter().filter(|(k, _)| !k.is_empty() && *k != x_key).take(8) {
        let mut obj = serde_json::Map::new();
        obj.insert("key".to_owned(), Value::String(k));
        obj.insert("label".to_owned(), Value::String(label));
        if let Some(f) = format {
            obj.insert("format".to_owned(), f.clone());
        }
        cols.push(Value::Object(obj));
    }
    cols
}

/// `fallbackTextFor`.
pub fn fallback_text_for(tree: &AidenUiNodeV1, scope: &AidenUiScope, options: FallbackTextOptions) -> String {
    let mut out = FallbackLines::new(options);
    emit_lines(tree, scope, &mut out);
    let text = out.lines.join("\n");
    if text.encode_utf16().count() > AIDEN_UI_LIMITS.fallback_chars {
        format!("{}…", clip_chars(&text, AIDEN_UI_LIMITS.fallback_chars - 1))
    } else {
        text
    }
}
