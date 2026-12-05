//! port-of: renderer/components/interface-polish.test.tsx

use aiden_feature_transcript::TranscriptHost;
use aiden_ui::pal::Tone;
use serde_json::json;

use crate::support::{host, mount};

/// ts: tinted error text renders one explicit foreground utility
#[test]
fn tinted_error_text_renders_one_explicit_foreground() {
    // The transcript's tinted error text is the failure title: it takes the red status ink, and
    // only that ink (never a second, raw red).
    for dark in [false, true] {
        let mut fake = host(json!([]));
        fake.dark = dark;
        fake.snapshot.error = Some("The model server closed the connection.".into());
        let red = fake.markdown_theme().pal.status(Tone::Red).ink;
        let h = mount(fake);
        let title = h
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("Generation failed"))
            .expect("the failure title");
        assert_eq!(title.text_color, Some(red), "dark: {dark}");
        let reason = h
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("The model server closed the connection."))
            .unwrap();
        assert_ne!(reason.text_color, Some(red), "the reason stays in secondary ink");
    }
}
