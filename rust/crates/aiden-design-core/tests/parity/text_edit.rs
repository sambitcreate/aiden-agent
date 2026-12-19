//! port-of: renderer/shared/design-canvas/text-edit.test.ts

use aiden_design_core::text_edit::{
    DesignTextChange, DesignTextEditFailure, DesignTextEditPlan, DesignTextStamp, plan_design_text_edit,
    reverse_design_text_changes, stamp_line,
};
use regex::Regex;

const PAGE: &str = "<!doctype html>\n<html>\n  <head>\n    <title>Pricing</title>\n    <style>h1::after { content: \"Pricing\"; }</style>\n  </head>\n  <body>\n    <section data-aiden-src=\"design/hero.html:8\">\n      <h1>\n        Ship   faster\n      </h1>\n      <p>Tom &amp; Jerry&#39;s plan</p>\n      <h2>Pricing</h2>\n      <!-- Pricing notes -->\n      <p>Two <b>bold</b> words</p>\n    </section>\n    <footer data-aiden-src=\"design/hero.html:17\"><a href=\"/pricing\">Pricing</a></footer>\n  </body>\n</html>\n";

fn at(stamp: &str) -> DesignTextStamp<'_> {
    DesignTextStamp { stamp: Some(stamp), path: "design/hero.html" }
}

fn change(before: &str, after: &str) -> DesignTextChange {
    DesignTextChange { before: before.into(), after: after.into() }
}

fn unwrap_ok(plan: DesignTextEditPlan) -> String {
    match plan {
        DesignTextEditPlan::Ok { source } => source,
        DesignTextEditPlan::Err { reason } => panic!("expected Ok, got Err({reason:?})"),
    }
}

/// ts: a text node's new words go where its old words are, whatever whitespace the file used
#[test]
fn a_text_nodes_new_words_go_where_its_old_words_are_whatever_whitespace_the_file_used() {
    let source = unwrap_ok(plan_design_text_edit(
        PAGE,
        &[change("\n        Ship faster\n      ", "\n        Ship sooner\n      ")],
        None,
    ));
    assert!(Regex::new(r"<h1>\n {8}Ship sooner\n {6}</h1>").unwrap().is_match(&source));
    assert_eq!(source.replace("Ship sooner", "Ship   faster"), PAGE);
}

/// ts: entities in the file match the decoded text, and new text is escaped
#[test]
fn entities_in_the_file_match_the_decoded_text_and_new_text_is_escaped() {
    let source =
        unwrap_ok(plan_design_text_edit(PAGE, &[change("Tom & Jerry's plan", "Tom & Jerry's <best> plan")], None));
    assert!(source.contains("<p>Tom &amp; Jerry's &lt;best&gt; plan</p>"));
}

/// ts: text in the title, a style or a comment never counts, but two real places are ambiguous
#[test]
fn text_in_the_title_a_style_or_a_comment_never_counts_but_two_real_places_are_ambiguous() {
    assert_eq!(
        plan_design_text_edit(PAGE, &[change("Pricing", "Plans")], None),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::Ambiguous }
    );
    let footer = unwrap_ok(plan_design_text_edit(PAGE, &[change("Pricing", "Plans")], Some(at("design/hero.html:17"))));
    assert!(footer.contains("<a href=\"/pricing\">Plans</a>"));
    assert!(footer.contains("<h2>Pricing</h2>"));
    assert!(footer.contains("<title>Pricing</title>"));
}

/// ts: a stamp whose line went stale finds the words only inside the elements stamped that way
#[test]
fn a_stamp_whose_line_went_stale_finds_the_words_only_inside_stamped_elements() {
    let moved = PAGE.replace("  </head>", &format!("{}  </head>", "    <meta name=\"x\">\n".repeat(40)));
    let footer =
        unwrap_ok(plan_design_text_edit(&moved, &[change("Pricing", "Plans")], Some(at("design/hero.html:17"))));
    assert!(footer.contains("<a href=\"/pricing\">Plans</a>"));
    assert!(footer.contains("<h2>Pricing</h2>"));
    let section = unwrap_ok(plan_design_text_edit(
        &moved,
        &[change("Tom & Jerry's plan", "Our plan")],
        Some(at("design/hero.html:8")),
    ));
    assert!(section.contains("<p>Our plan</p>"));
    assert_eq!(
        plan_design_text_edit(&moved, &[change("Tom & Jerry's plan", "Our plan")], Some(at("design/hero.html:17"))),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
    assert_eq!(
        plan_design_text_edit(&moved, &[change("Tom & Jerry's plan", "Our plan")], Some(at("design/hero.html:20"))),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
    let anywhere =
        plan_design_text_edit(&moved, &[change("Tom & Jerry's plan", "Our plan")], Some(at("design/hero.html")));
    assert!(matches!(anywhere, DesignTextEditPlan::Ok { .. }));
}

/// ts: an element stamped the same way inside itself is followed to its own end tag
#[test]
fn an_element_stamped_the_same_way_inside_itself_is_followed_to_its_own_end_tag() {
    let nested = format!(
        "<body>\n<div data-aiden-src=\"design/hero.html:2\"><div><p>Inner</p></div><p>After</p></div>\n{}<p>Outside</p>\n</body>",
        "<br>\n".repeat(40)
    );
    assert!(matches!(
        plan_design_text_edit(&nested, &[change("After", "Later")], Some(at("design/hero.html:2"))),
        DesignTextEditPlan::Ok { .. }
    ));
    let stale = nested.replace("<body>\n", &format!("<body>\n{}", "\n".repeat(40)));
    assert!(matches!(
        plan_design_text_edit(&stale, &[change("After", "Later")], Some(at("design/hero.html:2"))),
        DesignTextEditPlan::Ok { .. }
    ));
    assert_eq!(
        plan_design_text_edit(&stale, &[change("Outside", "x")], Some(at("design/hero.html:2"))),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
}

/// ts: with a stale line, words count only where their nearest stamp is exactly the edited element's
#[test]
fn with_a_stale_line_words_count_only_where_nearest_stamp_matches() {
    let page = format!(
        "<body>\n{}<section data-aiden-src=\"design/hero.html:2\">\n  <h2>Plans</h2>\n  <div data-aiden-src=\"design/hero.html:3\"><h2>Plans</h2><p>Monthly</p></div>\n  <p>Yearly</p>\n</section>\n<p data-aiden-src=\"design/HERO.html:2\">Hello</p>\n</body>",
        "\n".repeat(40)
    );
    let section =
        unwrap_ok(plan_design_text_edit(&page, &[change("Plans", "Pricing")], Some(at("design/hero.html:2"))));
    assert!(Regex::new(r"<section[^>]*>\s*<h2>Pricing</h2>\s*<div[^>]*><h2>Plans</h2>").unwrap().is_match(&section));
    let card = unwrap_ok(plan_design_text_edit(&page, &[change("Plans", "Tiers")], Some(at("design/hero.html:3"))));
    assert!(Regex::new(r"<div[^>]*><h2>Tiers</h2>").unwrap().is_match(&card));
    assert_eq!(
        plan_design_text_edit(&page, &[change("Monthly", "x")], Some(at("design/hero.html:2"))),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
    assert!(matches!(
        plan_design_text_edit(&page, &[change("Yearly", "Annual")], Some(at("design/hero.html:2"))),
        DesignTextEditPlan::Ok { .. }
    ));
    assert_eq!(
        plan_design_text_edit(&page, &[change("Hello", "Hi")], Some(at("design/hero.html:2"))),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
}

/// ts: a part of a longer text is not a text node, and missing or blank text is not found
#[test]
fn a_part_of_a_longer_text_is_not_a_text_node_and_missing_or_blank_is_not_found() {
    assert_eq!(
        plan_design_text_edit(PAGE, &[change("Ship", "Sail")], None),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
    assert_eq!(
        plan_design_text_edit(PAGE, &[change("Nowhere", "x")], None),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
    assert_eq!(
        plan_design_text_edit(PAGE, &[change("  ", "x")], None),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound }
    );
    assert_eq!(
        plan_design_text_edit(PAGE, &[change("Same", "Same")], None),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::Unchanged }
    );
}

/// ts: several text nodes change together, or none do; Undo writes them back
#[test]
fn several_text_nodes_change_together_or_none_do_undo_writes_them_back() {
    let changes = vec![change("Two ", "Three "), change(" words", " lines")];
    let source = unwrap_ok(plan_design_text_edit(PAGE, &changes, None));
    assert!(source.contains("<p>Three <b>bold</b> lines</p>"));
    let undone = unwrap_ok(plan_design_text_edit(&source, &reverse_design_text_changes(&changes), None));
    assert_eq!(undone, PAGE);
    let mut with_ambig = changes;
    with_ambig.push(change("Pricing", "Plans"));
    assert_eq!(
        plan_design_text_edit(PAGE, &with_ambig, None),
        DesignTextEditPlan::Err { reason: DesignTextEditFailure::Ambiguous }
    );
}

/// ts: a stamp counts only for its own file
#[test]
fn a_stamp_counts_only_for_its_own_file() {
    assert_eq!(stamp_line(Some("design/hero.html:17"), "design/hero.html"), Some(17));
    assert_eq!(stamp_line(Some("design/other.html:17"), "design/hero.html"), None);
    assert_eq!(stamp_line(Some("design/hero.html:x"), "design/hero.html"), None);
    assert_eq!(stamp_line(None, "design/hero.html"), None);
}
