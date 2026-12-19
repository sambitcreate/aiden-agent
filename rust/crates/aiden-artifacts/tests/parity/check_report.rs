//! port-of: main/services/check-report.test.ts

use aiden_artifacts::check_report::{
    CHECK_REPORT_MAX_CHARS, CHECK_REPORT_MAX_FINDINGS, CheckReport, format_check_report,
};

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// ts: a report whose findings are too long still says how many more there are and what was not checked
#[test]
fn a_report_whose_findings_are_too_long_still_says_how_many_more_there_are_and_what_was_not_checked() {
    let findings: Vec<String> =
        (0..14).map(|index| format!("Finding {index} is wrong: {}", "detail ".repeat(100))).collect();
    let text = format_check_report(&CheckReport {
        label: "Script check",
        findings: &findings,
        fix: "Fix them.",
        unchecked: &["1 module script".to_owned()],
        clean: None,
    });
    assert!(js_len(&text) <= CHECK_REPORT_MAX_CHARS, "{} characters", js_len(&text));
    assert!(text.starts_with("\nScript check: 14 problems found. Fix them."), "{text}");
    let listed: Vec<&str> = text.split('\n').filter(|line| line.starts_with("- Finding")).collect();
    assert_eq!(listed.len(), CHECK_REPORT_MAX_FINDINGS, "each of the first ten is still there, cut");
    for (index, line) in listed.iter().enumerate() {
        assert!(line.starts_with(&format!("- Finding {index} is wrong: detail")), "{line}");
        assert!(line.ends_with('…'), "{line}");
    }
    assert!(text.ends_with("\n- …and 4 more\nNot checked: 1 module script."), "{text}");
}

/// ts: short findings stay whole while the long ones beside them are cut
#[test]
fn short_findings_stay_whole_while_the_long_ones_beside_them_are_cut() {
    let short = "The chart reads $pr.title, which the source does not have.";
    let findings = [short.to_owned(), "x".repeat(5_000), short.to_owned(), "y".repeat(5_000)];
    let text = format_check_report(&CheckReport {
        label: "Page check",
        findings: &findings,
        fix: "Fix them, then update the page.",
        ..CheckReport::default()
    });
    assert!(js_len(&text) <= CHECK_REPORT_MAX_CHARS);
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines.iter().filter(|line| **line == format!("- {short}")).count(), 2);
    let cut = |line: &str, letter: char| {
        line.strip_prefix("- ")
            .and_then(|rest| rest.strip_suffix('…'))
            .is_some_and(|body| !body.is_empty() && body.chars().all(|c| c == letter))
    };
    assert!(lines[..lines.len() - 1].iter().any(|line| cut(line, 'x')));
    assert!(lines.last().is_some_and(|line| cut(line, 'y')));
}

/// ts: a cut never splits a character made of two code units
#[test]
fn a_cut_never_splits_a_character_made_of_two_code_units() {
    // Each finding is long enough to be cut; the faces start one unit in, so a cut at an even
    // length would split one. A split would panic on the byte slice or lose the last face.
    let findings = vec![format!("a{}", "😀".repeat(400)); 10];
    let text = format_check_report(&CheckReport {
        label: "Visual check",
        findings: &findings,
        fix: "Fix them.",
        unchecked: &[format!("b{}", "😀".repeat(400))],
        clean: None,
    });
    assert!(js_len(&text) <= CHECK_REPORT_MAX_CHARS);
    for line in text.split('\n').filter(|line| line.starts_with("- a")) {
        let faces = line.strip_prefix("- a").and_then(|rest| rest.strip_suffix('…')).unwrap();
        assert!(!faces.is_empty() && faces.chars().all(|c| c == '😀'), "{line}");
    }
    let unchecked = text.rsplit('\n').next().unwrap();
    let faces = unchecked.strip_prefix("Not checked: b").and_then(|rest| rest.strip_suffix('…')).unwrap();
    assert!(!faces.is_empty() && faces.chars().all(|c| c == '😀'), "the not-checked line is cut too, and kept");
}

/// ts: a report that fits is left as written
#[test]
fn a_report_that_fits_is_left_as_written() {
    assert_eq!(
        format_check_report(&CheckReport {
            label: "Script check",
            findings: &["One script will not run.".to_owned()],
            fix: "Fix it.",
            ..CheckReport::default()
        }),
        "\nScript check: 1 problem found. Fix it.\n- One script will not run."
    );
    assert_eq!(
        format_check_report(&CheckReport {
            label: "Script check",
            fix: "Fix it.",
            clean: Some("all 2 inline scripts compile"),
            ..CheckReport::default()
        }),
        "\nScript check: no problems found; all 2 inline scripts compile."
    );
}
