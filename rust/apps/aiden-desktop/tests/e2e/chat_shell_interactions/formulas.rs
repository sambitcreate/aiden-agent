//! Formulas in the running app (`renderer/lib/markdown-math.ts`): typeset off the window's thread,
//! so a reply that is done must be drawn again when they are ready.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_e2e::{AppHarness, Options, ToolScenario};

const QUESTION: &str = "Show me your formulas.";

/// Enough formulas that the last ones are ready after the reply is.
fn formulas() -> Vec<String> {
    (0..40).map(|i| format!("\\int_0^{{{i}}} \\left(\\frac{{x}}{{c}}\\right) \\neq \\sqrt{{{i}}}")).collect()
}

/// rust-only: display formulas, one of them too long for any window, a derivation, and a price.
#[test]
fn a_replys_formulas_are_typeset_once_they_are_ready() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Formulas E2E"));
    app.finish_lm_studio_onboarding();
    // The window's waker, asked by the thread that typesets.
    let woken = Arc::new(AtomicBool::new(false));
    let wake = Arc::clone(&woken);
    app.h.update(move |s, _| {
        s.start(Arc::new(move || {
            if std::thread::current().name() == Some("rune-math") {
                wake.store(true, Ordering::Release);
            }
        }));
    });
    let long = (0..32).map(|i| format!("c_{{{i}}}")).collect::<Vec<_>>().join(" + ");
    // Too large for one picture at the usual sharpness.
    let line = "\\frac{d}{dx}\\left(\\frac{x^2+1}{\\sqrt{x^2+1}}\\right) &= \\frac{2x\\sqrt{x^2+1} - x}{x^2+1} && \\text{(chain rule)}";
    let derivation = format!("\\begin{{aligned}}\n{}\n\\end{{aligned}}", [line; 12].join(" \\\\\n"));
    let mut formulas = formulas();
    formulas.push(derivation);
    let blocks: Vec<String> = formulas.iter().map(|tex| format!("$$\n{tex}\n$$")).collect();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: QUESTION.to_owned(),
            calls: Vec::new(),
            final_text: format!("From $5 to $6.\n\n$$\n{long}\n$$\n\n{}\n\nThat is all.", blocks.join("\n\n")),
        })
        .expect("scripted reply");
    app.send(QUESTION);
    app.wait_until("every formula is typeset", |a| {
        let shown = a.all("img");
        let has = |tex: &str| shown.iter().any(|n| n.name() == Some(tex));
        has(&long) && formulas.iter().all(|tex| has(tex))
    });
    assert!(woken.load(Ordering::Acquire), "an idle window is woken to draw them");
    assert!(!app.has_text_containing("\\frac"), "no source is left");
    assert!(app.has_text_containing("From $5 to $6."), "a price is no formula");

    // The long one scrolls on its own; the reply keeps its width.
    let wide = app.all("img").into_iter().find(|n| n.name() == Some(&long)).expect("the long formula").info;
    let scroller = app.h.elements().into_iter().find(|e| e.path.ends_with("/scroll") && wide.path.starts_with(&e.path));
    let scroller = scroller.expect("a scroller of its own");
    assert!(wide.rect[2] > scroller.rect[2], "{:?} in {:?}", wide.rect, scroller.rect);
}
