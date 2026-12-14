//! `WebExtractRecap` (`renderer/components/web-extract-recap.tsx`): the values a `web_fetch`
//! extract call read, under its activity line: each name and value with the page line it came
//! from, so the owner can check a number against its source without opening the page.

use aiden_markdown::MarkdownTheme;
use aiden_protocol::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, col, icon, row, text};

/// `WEB_EXTRACT_ERROR_MESSAGES` (`renderer/shared/web-extract.ts`).
pub fn web_extract_error_message(code: &str) -> Option<&'static str> {
    match code {
        "setup" => Some("the extraction model is not set up"),
        "auth" => Some("the extraction model rejected every saved key"),
        "quota" => Some("the extraction model is rate-limited or out of quota"),
        "timeout" => Some("the extraction model did not answer in time"),
        "unavailable" => Some("the extraction model could not be reached"),
        "invalid-response" => Some("the extraction model sent an answer Aiden could not read"),
        _ => None,
    }
}

/// One validated field in a [`WebExtractRecapV1`].
#[derive(Debug, Clone, PartialEq)]
pub struct WebExtractRecapField {
    pub name: String,
    pub status: String,
    pub value: Option<String>,
    pub confidence: Option<f64>,
    pub source_line: Option<String>,
    pub not_found: bool,
}

/// Validated `WebExtractRecapV1` for rendering in the transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct WebExtractRecapV1 {
    pub host: String,
    pub cut: bool,
    pub error: Option<String>,
    pub fields: Vec<WebExtractRecapField>,
}

/// Parses a `serde_json::Value` (`step.extra["extraction"]`) into a [`WebExtractRecapV1`].
pub fn parse_recap_value(value: &Value) -> Option<WebExtractRecapV1> {
    let obj = value.as_object()?;
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let host = obj.get("host").and_then(Value::as_str)?.trim();
    if host.is_empty() || host.contains('\n') || host.contains('\r') {
        return None;
    }
    let cut = obj.get("cut").and_then(Value::as_bool)?;
    let error = match obj.get("error") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let code = v.as_str()?;
            web_extract_error_message(code)?;
            Some(code.to_owned())
        }
    };
    let raw_fields = obj.get("fields").and_then(Value::as_array)?;
    if error.is_none() == raw_fields.is_empty() {
        return None;
    }
    let mut fields = Vec::with_capacity(raw_fields.len());
    for entry in raw_fields {
        let fo = entry.as_object()?;
        let name = fo.get("name").and_then(Value::as_str)?.to_owned();
        let status = fo.get("status").and_then(Value::as_str)?.to_owned();
        if !matches!(status.as_str(), "extracted" | "uncertain" | "null") {
            return None;
        }
        fields.push(WebExtractRecapField {
            name,
            status,
            value: fo.get("value").and_then(Value::as_str).map(str::to_owned),
            confidence: fo.get("confidence").and_then(Value::as_f64),
            source_line: fo.get("sourceLine").and_then(Value::as_str).map(str::to_owned),
            not_found: fo.get("notFound").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    Some(WebExtractRecapV1 { host: host.to_owned(), cut, error, fields })
}

/// `webExtractFieldLabel`: a field name as people read it: `pro_monthly` -> `pro monthly`.
pub fn web_extract_field_label(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut in_underscores = false;
    for ch in name.chars() {
        if ch == '_' {
            if !in_underscores {
                out.push(' ');
                in_underscores = true;
            }
        } else {
            out.push(ch);
            in_underscores = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() { name.to_owned() } else { trimmed.to_owned() }
}

/// Renders `WebExtractRecap` (`renderer/components/web-extract-recap.tsx`).
pub fn view(key: &str, recap: &WebExtractRecapV1, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let title = format!("Values read from {}", recap.host);

    let header = row()
        .key(format!("{key}-header"))
        .items_center()
        .gap(6.0)
        .child(icon(&aiden_icons::lucide::GLOBE, 14.0).color(p.text2))
        .child(text(recap.host.clone()).font(t.small).color(p.text2).truncate().selectable(true));

    let mut card = col()
        .key(key.to_owned())
        .role("region")
        .label(title)
        .w_full()
        .radius(RADII.card)
        .fill(p.well)
        .px(14.0)
        .py(12.0)
        .child(header);

    if let Some(err_code) = &recap.error {
        let msg = web_extract_error_message(err_code).unwrap_or("extraction failed");
        card = card.child(
            text(format!("Couldn’t read the values: {msg}. The page was read instead."))
                .key(format!("{key}-error"))
                .font(t.small)
                .color(p.text2)
                .wrap()
                .selectable(true)
                .mt(6.0),
        );
    } else {
        let mut dl = col().key(format!("{key}-fields")).gap(10.0).mt(8.0).w_full();
        for field in &recap.fields {
            let label_text = web_extract_field_label(&field.name);
            let mut value_col = col().grow(1.0).min_w(0.0).gap(2.0);
            if field.status == "null" {
                value_col = value_col.child(text("Not on the page").font(t.regular).color(p.text3).selectable(true));
            } else {
                let mut val_row = row().items_center().flex_wrap().gap(8.0);
                if let Some(val) = &field.value {
                    let style = if field.status == "extracted" {
                        rune::TextStyle { weight: 500.0, ..t.regular }
                    } else {
                        t.regular
                    };
                    let ink = if field.status == "extracted" { p.text } else { p.text2 };
                    val_row = val_row.child(text(val.clone()).font(style).color(ink).wrap().selectable(true));
                }
                if field.status == "uncertain" {
                    val_row = val_row.child(badge("Guess", BadgeColor::Warning, true, p, t));
                }
                value_col = value_col.child(val_row);

                if let Some(src) = &field.source_line {
                    value_col = value_col.child(
                        text(src.clone())
                            .key(format!("{key}-source-{}", field.name))
                            .role("blockquote")
                            .font(t.small)
                            .color(p.text3)
                            .wrap()
                            .selectable(true),
                    );
                } else if field.not_found {
                    value_col = value_col.child(
                        text("Not found on the page")
                            .key(format!("{key}-not-found-{}", field.name))
                            .font(t.small)
                            .color(p.text3)
                            .selectable(true),
                    );
                }
            }

            let entry_row = row()
                .key(format!("{key}-field-{}", field.name))
                .w_full()
                .gap(16.0)
                .child(
                    text(label_text)
                        .key(format!("{key}-term-{}", field.name))
                        .role("term")
                        .w(120.0)
                        .font(t.small)
                        .color(p.text2)
                        .wrap()
                        .selectable(true),
                )
                .child(value_col);
            dl = dl.child(entry_row);
        }
        card = card.child(dl);
    }

    if recap.cut {
        card = card.child(
            text("Only the first part of the page was read.")
                .key(format!("{key}-cut"))
                .font(t.small)
                .color(p.text3)
                .wrap()
                .selectable(true)
                .mt(8.0),
        );
    }

    card
}
