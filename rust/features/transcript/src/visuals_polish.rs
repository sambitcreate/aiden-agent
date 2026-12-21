//! GenUI streaming polish (`W3-5`, `OC-09`):
//! - Streaming fence-prefix holdback (`may_open_ui`, `holdback_streaming_ui_fence`) so partial
//!   ```` ``` ```` / ```` ```aiden-ui ```` lines never flash as raw code blocks while streaming.
//! - Clean plain-text `.selection_copy(...)` and `chat_find` match highlighting on native AUM
//!   cards with zero eager per-render tree walks.

use std::cell::Cell;

use aiden_transcript_core::chat_find::{CHAT_FIND_MATCH_LIMIT, find_text_matches};
use aiden_ui::pal::Pal;
use rune::{El, TextHighlight};

/// Recognized GenUI fence info-string targets held back while streaming.
const UI_FENCE_TARGETS: [&str; 2] = ["aiden-ui", "ui"];

fn leading_spaces_at_most_three(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    (spaces <= 3).then(|| &line[spaces..])
}

/// Returns `true` when `line` could still become an opening GenUI code fence (```` ```aiden-ui ````
/// or ```` ```ui ```` or their `~~~` forms) while an assistant reply streams.
///
/// Partial prefixes (`` ` ``, `` `` ``, ```` ``` ````, ```` ```a ````, ```` ```aiden- ````,
/// ```` ```aiden-ui ````, ```` ```u ````, ```` ```ui ````) return `true`. Ordinary language fences
/// such as ```` ```rust ```` or ```` ```json ```` return `false` immediately so code blocks never stall.
#[must_use]
pub fn may_open_ui(line: &str) -> bool {
    let trimmed = line.trim_end_matches('\r');
    let Some(rest) = leading_spaces_at_most_three(trimmed) else {
        return false;
    };
    let Some(ch) = rest.chars().next().filter(|c| *c == '`' || *c == '~') else {
        return false;
    };
    let run = rest.chars().take_while(|c| *c == ch).count();
    let after = &rest[run..];
    if run < 3 {
        // Only 1 or 2 fence characters so far with nothing else on the line.
        return after.is_empty();
    }
    let info = after.trim_start();
    if info.is_empty() {
        return true;
    }
    // Opening fence info string cannot contain backticks for backtick fences.
    if ch == '`' && info.contains('`') {
        return false;
    }
    let token = info.split_whitespace().next().unwrap_or("");
    let lower = token.to_ascii_lowercase();
    UI_FENCE_TARGETS.iter().any(|target| target.starts_with(lower.as_str()))
}

fn fence_open_marker(line: &str) -> Option<(char, usize, &str)> {
    let rest = leading_spaces_at_most_three(line.trim_end_matches('\r'))?;
    let ch = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = rest.chars().take_while(|c| *c == ch).count();
    if run < 3 {
        return None;
    }
    let info = rest[run..].trim_start();
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, run, info))
}

fn is_closing_fence(line: &str, ch: char, min_len: usize) -> bool {
    let Some(rest) = leading_spaces_at_most_three(line.trim_end_matches('\r')) else {
        return false;
    };
    let run = rest.chars().take_while(|c| *c == ch).count();
    run >= min_len && rest[run..].trim().is_empty()
}

fn is_ui_fence_info(info: &str) -> bool {
    let token = info.split_whitespace().next().unwrap_or("");
    UI_FENCE_TARGETS.iter().any(|target| token.eq_ignore_ascii_case(target))
}

/// Holds back a streaming trailing partial fence line (or an unclosed ```` ```aiden-ui ```` /
/// ```` ```ui ```` block) so incomplete GenUI fences never flash as raw code blocks while
/// streaming. Settled text and completed fences before the held tail pass through untouched.
#[must_use]
pub fn holdback_streaming_ui_fence(src: &str) -> &str {
    if src.is_empty() {
        return src;
    }
    let mut open: Option<(char, usize, bool, usize)> = None;
    let mut offset = 0usize;
    let mut last_line_start = 0usize;
    let mut last_line = "";
    let mut ended_with_newline = false;
    let mut closed_on_last_line = false;

    for raw in src.split_inclusive('\n') {
        let line_start = offset;
        offset += raw.len();
        ended_with_newline = raw.ends_with('\n');
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        last_line_start = line_start;
        last_line = line;
        closed_on_last_line = false;

        if let Some((ch, len, _is_ui, _open_start)) = open {
            if is_closing_fence(line, ch, len) {
                open = None;
                closed_on_last_line = true;
            }
            continue;
        }
        if let Some((ch, run, info)) = fence_open_marker(line) {
            // Only lock in as an open fence once a newline follows, OR if this is already a
            // confirmed UI fence or non-UI language fence.
            let is_ui = is_ui_fence_info(info);
            if ended_with_newline || (!info.is_empty() && !may_open_ui(line)) {
                open = Some((ch, run, is_ui, line_start));
            }
        }
    }

    // If an unclosed `aiden-ui` / `ui` fence is currently streaming, hold back the whole block
    // until it closes or the reply completes.
    if let Some((_, _, true, open_start)) = open {
        return src[..open_start].trim_end_matches(['\r', '\n']);
    }

    // If outside any open fence and the final unterminated line could still become a UI fence
    // (and wasn't itself the closing fence of a completed block), hold back just that trailing line.
    if open.is_none() && !closed_on_last_line && !ended_with_newline && may_open_ui(last_line) {
        return src[..last_line_start].trim_end_matches(['\r', '\n']);
    }

    src
}

/// Attaches clean plain-text `.selection_copy(...)` and optional `chat_find` match highlighting
/// to a native AUM visual's body container without eagerly walking the AUM tree on every render.
pub(crate) fn decorate_native_visual_body(body: El, visual_id: &str, find_query: Option<&str>, pal: &Pal) -> El {
    let body = body.selection_group(true).selection_copy(|sel| {
        let pieces: Vec<&str> = sel
            .texts()
            .iter()
            .filter(|t| t.is_selected())
            .filter_map(|t| {
                let s = t.text();
                (!s.is_empty()).then_some(s)
            })
            .collect();
        (!pieces.is_empty()).then(|| pieces.join("\n"))
    });
    let Some(query) = find_query.map(str::trim).filter(|q| !q.is_empty()) else {
        return body;
    };
    let warning = pal.support[2];
    let match_bg = warning.fill.alpha(warning.fill.a * 0.28);
    let query = query.to_owned();
    let visual_id = visual_id.to_owned();
    let cursor = Cell::new(0usize);
    body.highlight_texts(move |s| {
        let remaining = CHAT_FIND_MATCH_LIMIT.saturating_sub(cursor.get());
        if remaining == 0 {
            return Vec::new();
        }
        find_text_matches(s, &query, remaining)
            .into_iter()
            .map(|range| {
                let idx = cursor.get();
                cursor.set(idx + 1);
                TextHighlight::new(range, match_bg)
                    .radius(0.0)
                    .pad(0.0)
                    .vpad(0.0)
                    .key(format!("aiden-ui-find-{visual_id}-{idx}"))
            })
            .collect::<Vec<_>>()
    })
}

/// A fenced Markdown block carrying `code` in `lang` for the chat's code renderer, or `None` when
/// no fence can hold it (lines starting with both fence markers).
pub(crate) fn code_fence_source(code: &str, lang: &str) -> Option<String> {
    let starts = |marker: &str| code.lines().any(|line| line.trim_start().starts_with(marker));
    let fence = if !starts("```") {
        "```"
    } else if !starts("~~~") {
        "~~~"
    } else {
        return None;
    };
    let lang: String =
        lang.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#' | '.')).collect();
    let body = code.strip_suffix('\n').unwrap_or(code);
    Some(format!("{fence}{lang}\n{body}\n{fence}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_genui_core::aiden_ui::ChatUiVisualV1;
    use aiden_genui_core::aiden_ui::compile::{CompileAumOptions, compile_aum};

    fn compile_visual(markup: &str) -> ChatUiVisualV1 {
        let compiled = compile_aum(markup, CompileAumOptions::default());
        let tree = compiled.tree.expect("valid AUM markup");
        ChatUiVisualV1 {
            version: 1,
            kind: "ui".to_owned(),
            id: "vis-1".to_owned(),
            tool_call_id: None,
            title: compiled.title.unwrap_or_else(|| "Summary".to_owned()),
            catalog_version: 1,
            tree,
            data_json: None,
            state: compiled.state,
            fallback_text: "Fallback text".to_owned(),
            layout: None,
        }
    }

    #[test]
    fn may_open_ui_holds_partial_ui_fences_and_passes_other_languages() {
        for partial in [
            "`",
            "``",
            "```",
            "```a",
            "```ai",
            "```aiden-",
            "```aiden-ui",
            "```u",
            "```ui",
            "~~~",
            "~~~aiden-ui",
            "   ```aiden",
        ] {
            assert!(may_open_ui(partial), "expected holdback for `{partial}`");
        }
        for other in ["```rust", "```ts", "```json", "plain text", "    ```aiden-ui", "```aiden-ui`bad"] {
            assert!(!may_open_ui(other), "must not hold back `{other}`");
        }
    }

    #[test]
    fn holdback_streaming_ui_fence_prevents_raw_fence_flash_without_truncating_prose() {
        assert_eq!(holdback_streaming_ui_fence("Here is the result:\n```"), "Here is the result:");
        assert_eq!(holdback_streaming_ui_fence("Here is the result:\n```aiden-"), "Here is the result:");
        assert_eq!(
            holdback_streaming_ui_fence("Here is the result:\n```aiden-ui\n<Card title=\"x\">"),
            "Here is the result:"
        );
        // Once the fence closes, everything passes through.
        let closed = "Here is the result:\n```aiden-ui\n<Text>ok</Text>\n```";
        assert_eq!(holdback_streaming_ui_fence(closed), closed);
        // Normal Rust code fence streams without stalling.
        let rust_code = "Code:\n```rust\nfn main() {}";
        assert_eq!(holdback_streaming_ui_fence(rust_code), rust_code);
    }

    #[test]
    fn code_goes_to_the_chat_renderer_in_a_fence_it_cannot_close() {
        assert_eq!(code_fence_source("let a = 1;\n", "rust").as_deref(), Some("```rust\nlet a = 1;\n```"));
        assert_eq!(code_fence_source("```js\nx\n```", "md").as_deref(), Some("~~~md\n```js\nx\n```\n~~~"));
        assert_eq!(code_fence_source("```\n~~~", ""), None);
        assert_eq!(code_fence_source("x", "c++ <evil>").as_deref(), Some("```c++evil\nx\n```"));
    }

    #[test]
    fn native_visual_copies_exact_selection_and_paints_find_marks_in_runtime() {
        use aiden_markdown::MarkdownTheme;
        use aiden_theme::Scheme;
        use rune::{Env, Key, KeyEvent, Mods, Runtime};

        struct Host {
            visual: ChatUiVisualV1,
            ui: crate::ui::TranscriptUi,
            snap: crate::host::TranscriptSnapshot,
            theme: MarkdownTheme,
        }
        impl crate::host::TranscriptSource for Host {
            fn transcript(&self) -> &crate::host::TranscriptSnapshot {
                &self.snap
            }
        }
        impl crate::host::TranscriptActions for Host {
            fn transcript_effect(&mut self, _: aiden_transcript_core::effects::TranscriptEffect, _: &mut rune::Tx) {}
            fn provider_failure_action(
                &mut self,
                _: &str,
                _: aiden_shared::provider_failure::ProviderFailureAction,
                _: &mut rune::Tx,
            ) {
            }
            fn switch_model(&mut self, _: &mut rune::Tx) {}
        }
        impl crate::host::TranscriptClock for Host {
            fn now_ms(&self) -> f64 {
                0.0
            }
        }
        impl crate::host::TranscriptHost for Host {
            fn transcript_ui(&self) -> &crate::ui::TranscriptUi {
                &self.ui
            }
            fn transcript_ui_mut(&mut self) -> &mut crate::ui::TranscriptUi {
                &mut self.ui
            }
            fn markdown_theme(&self) -> MarkdownTheme {
                self.theme
            }
        }

        let markup = r#"<Visual title="Release summary">
  <Heading level="2">Launch readiness</Heading>
  <Text>All launch checks green.</Text>
  <Stat label="Price" value={60} format="currency" />
  <Checklist items={[{label: "Verify launch SSO", done: true}]} />
</Visual>"#;
        let visual = compile_visual(markup);
        let mut ui = crate::ui::TranscriptUi::default();
        ui.find.open = true;
        ui.find.query.text = "launch".to_owned();
        let host = Host {
            visual,
            ui,
            snap: crate::host::TranscriptSnapshot::default(),
            theme: MarkdownTheme::fallback(Scheme::Light),
        };
        let mut rt = Runtime::new(
            host,
            |s, _| {
                rune::col().w(600.0).child(super::super::native_visual_view(s, None, &s.visual, false, &[], &s.theme))
            },
            (600.0, 400.0),
            Env::new(false, 1.0),
        );
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);

        // 1. Find paints exact case-insensitive marks across the native AUM card.
        let marks = |rt: &Runtime<Host>| -> Vec<String> {
            rt.elements().into_iter().filter(|e| e.role == "mark").filter_map(|e| e.text).collect()
        };
        assert_eq!(
            marks(&rt),
            vec!["Launch".to_owned(), "launch".to_owned(), "launch".to_owned()],
            "Find must paint marks across Heading, Text, and Checklist leaves"
        );

        // 2. Selecting only the heading on a mixed card copies ONLY that heading — never the whole card!
        let heading = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("Launch readiness"))
            .expect("heading text present");
        let heading_key = heading.key.expect("heading key");
        rt.update(move |_, tx| tx.select_all_text(&heading_key));
        rt.frame(0.016);
        let copy_mods = if cfg!(target_os = "macos") {
            Mods { cmd: true, ..Mods::default() }
        } else {
            Mods { ctrl: true, ..Mods::default() }
        };
        rt.key(KeyEvent { key: Key::Command('c'), mods: copy_mods });
        rt.frame(0.032);
        assert_eq!(
            clipboard.text().as_deref().map(String::as_str),
            Some("Launch readiness"),
            "selecting a single heading must not overwrite clipboard with the whole card"
        );

        // 3. Partial range selection inside body text copies only the exact slice.
        let body_text = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("All launch checks green."))
            .expect("body text present");
        let body_key = body_text.key.expect("body text key");
        rt.update(move |_, tx| tx.select_text(&body_key, 4..17));
        rt.frame(0.048);
        rt.key(KeyEvent { key: Key::Command('c'), mods: copy_mods });
        rt.frame(0.064);
        assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("launch checks"));

        // 4. Closing Find clears every painted mark on the native AUM card.
        rt.update(|s, _| s.ui.find.open = false);
        rt.frame(0.080);
        assert!(marks(&rt).is_empty(), "closing Find must clear painted marks");
    }
}
