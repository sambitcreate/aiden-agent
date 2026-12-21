//! Native GPU vector Mermaid diagram frame (`rune-kit` `mermaid` feature): quiet header bar,
//! accessible Expand-to-lightbox and Copy controls, and graceful fallback to the standard code
//! block whenever a Mermaid fence is unsupported or fails to parse.

use aiden_theme::generated::RADII;
use rune::{El, TextStyle, col, row, text};

use crate::code_block::{COPIED, COPY_CODE, inline_action_button};
use crate::theme::MarkdownTheme;

/// Accessible label for expanding a Mermaid diagram into the spring-zoom lightbox.
pub const EXPAND_DIAGRAM: &str = "Expand diagram";
/// Fallback label when a Mermaid source has no recognized diagram header word.
pub const MERMAID_LABEL: &str = "Mermaid diagram";

/// Actions raised from a rendered Mermaid diagram frame's header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagramAction {
    /// Open the diagram in the spring-zoom lightbox, returning focus to `trigger_key` on close.
    Expand { trigger_key: String },
    /// Copy the Mermaid source text to the clipboard.
    Copy(String),
}

/// Human-readable title for a local Mermaid source string (zero network; pure string inspection).
pub fn diagram_title(src: &str) -> &'static str {
    let first = src
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or("");
    match first.trim_end_matches("-beta").trim_end_matches("-v2") {
        "graph" | "flowchart" => "Flowchart",
        "sequenceDiagram" => "Sequence diagram",
        "stateDiagram" => "State diagram",
        "classDiagram" => "Class diagram",
        "erDiagram" => "Entity relationship diagram",
        "gantt" => "Gantt chart",
        "pie" => "Pie chart",
        "mindmap" => "Mind map",
        "timeline" => "Timeline",
        "journey" => "User journey",
        "gitGraph" => "Git graph",
        "quadrantChart" => "Quadrant chart",
        "xychart" => "XY chart",
        "sankey" => "Sankey diagram",
        "block" => "Block diagram",
        "requirementDiagram" => "Requirement diagram",
        c if c.starts_with("C4") => "C4 diagram",
        _ => MERMAID_LABEL,
    }
}

/// Wraps a rendered `rune_kit::mermaid` GPU vector card in Aiden's themed diagram frame with
/// header label, keyboard-accessible Expand button (when `expandable`), and Copy button.
#[allow(clippy::too_many_arguments, reason = "view function over diagram frame slots")]
pub fn frame<S: 'static>(
    key: &str,
    title: &str,
    source: &str,
    card: El,
    copied: bool,
    expandable: bool,
    on_action: impl Fn(&mut S, DiagramAction, &mut rune::Tx) + Clone + 'static,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let label_font =
        TextStyle { size: t.mini.size, line_height: t.mini.line_height, tracking: t.mini.size * 0.025, ..t.code };
    let mut actions = row().items_center().gap(2.0);
    if expandable {
        let trigger_key = format!("{key}-expand");
        let trigger_for_press = trigger_key.clone();
        let act = on_action.clone();
        actions = actions.child(inline_action_button(
            trigger_key,
            EXPAND_DIAGRAM,
            &aiden_icons::lucide::MAXIMIZE,
            None,
            Some(EXPAND_DIAGRAM),
            move |s, tx| act(s, DiagramAction::Expand { trigger_key: trigger_for_press.clone() }, tx),
            theme,
        ));
    }
    let copy_text = source.to_owned();
    let act = on_action;
    actions = actions.child(
        inline_action_button(
            format!("{key}-copy"),
            if copied { COPIED } else { COPY_CODE },
            if copied { &aiden_icons::lucide::CHECK } else { &aiden_icons::lucide::COPY },
            None,
            None,
            move |s, tx| act(s, DiagramAction::Copy(copy_text.clone()), tx),
            theme,
        )
        .group_opacity(if copied { 1.0 } else { 0.0 }, 1.0),
    );
    let header = row()
        .key(format!("{key}-header"))
        .items_center()
        .justify_between()
        .px(12.0)
        .py(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator.alpha(p.separator.a * 0.6))
        .border_layout()
        .child(text(title.to_uppercase()).font(label_font).color(p.text3).nowrap())
        .child(actions);
    let body = col().key(format!("{key}-body")).w_full().padding(8.0).items_center().child(card);
    col()
        .key(key.to_owned())
        .role("group")
        .label(title.to_owned())
        .hover_group()
        .w_full()
        .radius(RADII.card)
        .clip_rounded(RADII.card)
        .fill(p.well)
        .child(header)
        .child(body)
}

#[cfg(test)]
mod tests {
    use aiden_rune_test::Harness;
    use aiden_theme::Scheme;
    use rune::{Cx, El, col};

    use super::*;
    use crate::{ChatMarkdown, MarkdownEvent, MarkdownTheme};

    #[derive(Default)]
    struct MermaidDoc {
        source: String,
        streaming: bool,
        restricted: bool,
        events: Vec<MarkdownEvent>,
    }

    fn mount_mermaid(doc: MermaidDoc) -> Harness<MermaidDoc> {
        Harness::mount(
            doc,
            |s: &MermaidDoc, _: &mut Cx<MermaidDoc>| -> El {
                let theme = MarkdownTheme::fallback(Scheme::Dark);
                col().w(640.0).child(
                    ChatMarkdown::<MermaidDoc>::new("md", s.source.clone())
                        .streaming(s.streaming)
                        .restricted(s.restricted)
                        .on_event(|s, ev, _| s.events.push(ev))
                        .build(&theme),
                )
            },
            (680.0, 800.0),
            true,
        )
    }

    #[test]
    fn valid_mermaid_fence_renders_native_figure_with_expand_and_copy_controls() {
        let src = "```mermaid\nflowchart LR\n  A[Start] --> B[Finish]\n```\n";
        let mut h = mount_mermaid(MermaidDoc { source: src.to_owned(), ..MermaidDoc::default() });
        assert!(h.by_role("figure", "Flowchart").is_some(), "valid mermaid fence must render native vector figure");
        let expand = h.by_role("button", EXPAND_DIAGRAM).expect("Expand diagram button");
        h.click_node(&expand);
        assert!(
            matches!(
                h.state().events.as_slice(),
                [MarkdownEvent::OpenDiagram { block: 0, title, .. }] if title == "Flowchart"
            ),
            "clicking Expand emits OpenDiagram: {:?}",
            h.state().events
        );
    }

    #[test]
    fn invalid_mermaid_fence_gracefully_falls_back_to_code_block() {
        let src = "```mermaid\nkanban\n  todo[Item]\n```\n";
        let h = mount_mermaid(MermaidDoc { source: src.to_owned(), ..MermaidDoc::default() });
        assert!(h.by_role("figure", "Diagram").is_none(), "invalid mermaid must not render broken figure");
        assert!(h.by_role("button", EXPAND_DIAGRAM).is_none(), "fallback code block has no Expand diagram button");
        assert!(
            h.elements().iter().any(|e| e.key.as_deref() == Some("source")),
            "invalid mermaid falls back cleanly to Rune source code block"
        );
        assert!(
            h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("kanban"))),
            "fallback source block displays the raw Mermaid text"
        );
    }

    #[test]
    fn open_streaming_or_restricted_mermaid_hides_expand_until_settled() {
        let open = "```mermaid\nflowchart LR\n  A[One] --> B[Two]\n";
        let h = mount_mermaid(MermaidDoc { source: open.to_owned(), streaming: true, ..MermaidDoc::default() });
        assert!(h.by_role("figure", "Flowchart").is_some(), "streaming open mermaid still renders live");
        assert!(h.by_role("button", EXPAND_DIAGRAM).is_none(), "open streaming fence hides Expand until closed");

        let closed = format!("{open}```\n");
        let h = mount_mermaid(MermaidDoc { source: closed, restricted: true, ..MermaidDoc::default() });
        assert!(h.by_role("figure", "Flowchart").is_some());
        assert!(h.by_role("button", EXPAND_DIAGRAM).is_none(), "restricted markdown disables lightbox expand");
    }
}
