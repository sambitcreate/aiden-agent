//! Formulas in a Bot's chat (`bot-transcript-entries.tsx` draws replies with `Markdown`).

use aiden_feature_bots_pages::turns::BotTranscriptEntry;

use super::*;

const BOX: &str = "bcp-composer";
const TEX: &str = "\\left(\\frac{a}{b}\\right) \\neq \\sqrt{2}";

/// Where the formula's source can be read.
fn sources(a: &AppHarness) -> Vec<String> {
    let shown = a.h.elements().into_iter().filter(|e| e.text.as_deref().is_some_and(|text| text.contains("\\frac")));
    shown.map(|e| e.path).collect()
}

/// rust-only
#[test]
fn a_bots_formulas_are_typeset() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Formulas E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    create_bot(&mut app, "Tutor");
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: QUESTION.to_owned(),
            calls: Vec::new(),
            final_text: format!("From $5 to $6, and $x^2$ too.\n\n$$\n{TEX}\n$$"),
        })
        .expect("scripted reply");
    app.fill(BOX, QUESTION);
    app.press("Enter");
    let typeset = |a: &AppHarness| a.all("img").iter().any(|n| n.name() == Some(TEX));
    app.wait_until("the formula is typeset", typeset);
    // The saved reply takes the streamed one's place. "Not running" alone is also true before the turn starts.
    app.wait_until("the reply is saved", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        let saved = |entry: &BotTranscriptEntry| matches!(entry, BotTranscriptEntry::Assistant { text, .. } if text.contains(TEX));
        !pane.is_running() && pane.entries().last().is_some_and(|last| saved(last))
    });
    // The sidebar's line of the last message is plain text and shows the source.
    app.wait_until("the sidebar's preview", |a| !sources(a).is_empty());
    let shown = sources(&app);
    assert!(shown.iter().all(|path| path.contains("sidebar")), "source is left: {shown:?}");
    assert!(app.has_text_containing("From $5 to $6"), "a price is no formula");
    snap(&mut app, "bot-formulas");

    // Find draws the reply anew at every frame.
    app.press("Meta+f");
    app.wait_until("Find is open", |a| a.h.by_key("chat-find-input").is_some());
    assert!(typeset(&app), "the formula stays");
}
