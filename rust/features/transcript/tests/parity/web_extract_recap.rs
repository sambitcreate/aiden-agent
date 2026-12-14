//! port-of: renderer/components/web-extract-recap.test.tsx

use aiden_feature_transcript::web_extract_recap::{
    WebExtractRecapField, WebExtractRecapV1, view, web_extract_field_label,
};
use aiden_markdown::MarkdownTheme;
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use rune::{Cx, El};

const VIEWPORT: (f32, f32) = (640.0, 480.0);

fn sample_recap() -> WebExtractRecapV1 {
    WebExtractRecapV1 {
        host: "acme.example".to_owned(),
        cut: true,
        error: None,
        fields: vec![
            WebExtractRecapField {
                name: "pro_monthly".to_owned(),
                status: "extracted".to_owned(),
                value: Some("20".to_owned()),
                confidence: Some(0.97),
                source_line: Some("Pro is $20 per month, billed monthly.".to_owned()),
                not_found: false,
            },
            WebExtractRecapField {
                name: "team_yearly".to_owned(),
                status: "uncertain".to_owned(),
                value: Some("1399".to_owned()),
                confidence: Some(0.92),
                source_line: None,
                not_found: true,
            },
            WebExtractRecapField {
                name: "seats".to_owned(),
                status: "uncertain".to_owned(),
                value: Some("50".to_owned()),
                confidence: Some(0.4),
                source_line: Some("Up to 50 seats on Team.".to_owned()),
                not_found: false,
            },
            WebExtractRecapField {
                name: "enterprise".to_owned(),
                status: "null".to_owned(),
                value: None,
                confidence: None,
                source_line: None,
                not_found: false,
            },
        ],
    }
}

fn render_recap(recap: WebExtractRecapV1) -> Harness<WebExtractRecapV1> {
    Harness::mount(
        recap,
        |state: &WebExtractRecapV1, _cx: &mut Cx<WebExtractRecapV1>| -> El {
            let theme = MarkdownTheme::fallback(Scheme::Light);
            view("recap", state, &theme)
        },
        VIEWPORT,
        false,
    )
}

fn subtree_texts(h: &Harness<WebExtractRecapV1>, root_path: &str) -> Vec<String> {
    let prefix = format!("{root_path}/");
    h.elements()
        .into_iter()
        .filter(|e| e.path == root_path || e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect()
}

fn all_texts(h: &Harness<WebExtractRecapV1>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}

fn row_texts(h: &Harness<WebExtractRecapV1>, field_name: &str) -> Vec<String> {
    let key = format!("recap-field-{field_name}");
    let row = h.by_key(&key).expect("field row");
    subtree_texts(h, &row.info.path)
}

/// ts: each value shows next to its name with the page line it came from
#[test]
fn each_value_shows_next_to_its_name_with_the_page_line_it_came_from() {
    let h = render_recap(sample_recap());
    let card = h.by_role("region", "Values read from acme.example").expect("region");
    let card_texts = subtree_texts(&h, &card.info.path);
    assert!(card_texts.iter().any(|t| t == "acme.example"));

    let price = row_texts(&h, "pro_monthly");
    assert!(price.iter().any(|t| t == "pro monthly"));
    assert!(price.iter().any(|t| t == "20"));
    assert!(price.iter().any(|t| t == "Pro is $20 per month, billed monthly."));
    assert!(!price.iter().any(|t| t == "Guess"));
    let src_node = h.by_key("recap-source-pro_monthly").expect("source quote node");
    assert_eq!(src_node.info.role, "blockquote");

    assert!(card_texts.iter().any(|t| t == "Only the first part of the page was read."));
}

/// ts: guesses are labelled, and values missing from the page say so
#[test]
fn guesses_are_labelled_and_values_missing_from_the_page_say_so() {
    let h = render_recap(sample_recap());

    let not_found = row_texts(&h, "team_yearly");
    assert!(not_found.iter().any(|t| t == "Guess"));
    assert!(not_found.iter().any(|t| t == "Not found on the page"));

    let low_conf = row_texts(&h, "seats");
    assert!(low_conf.iter().any(|t| t == "Guess"));
    assert!(low_conf.iter().any(|t| t == "Up to 50 seats on Team."));

    let absent = row_texts(&h, "enterprise");
    assert!(absent.iter().any(|t| t == "Not on the page"));
    assert!(!absent.iter().any(|t| t == "Guess"));
}

/// ts: a failed extraction explains why and that the page was read instead
#[test]
fn failed_extraction_explains_why_and_that_the_page_was_read_instead() {
    let h = render_recap(WebExtractRecapV1 {
        host: "acme.example".to_owned(),
        cut: false,
        error: Some("quota".to_owned()),
        fields: Vec::new(),
    });
    let texts = all_texts(&h);
    assert!(
        texts.iter().any(|t| t.contains("rate-limited or out of quota. The page was read instead.")),
        "got {texts:?}",
    );
    assert!(h.all_by_role("term").is_empty());
}

/// ts: field names read as words
#[test]
fn field_names_read_as_words() {
    assert_eq!(web_extract_field_label("pro_monthly_price"), "pro monthly price");
    assert_eq!(web_extract_field_label("___"), "___");
}
