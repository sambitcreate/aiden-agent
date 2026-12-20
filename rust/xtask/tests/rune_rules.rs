//! Behavioral tests for Rune UI static rules (`motion-check`, `text-clip`, `dialog-size`) in
//! `cargo xtask aiden-rules`.

use std::process::Command;

use aiden_xtask::aiden_rules::check_staged;
use aiden_xtask::aiden_rules::rune_rules::{
    BaselineEntry, RUNE_BASELINE_PATH, check_repo, check_rune_rules, parse_baseline,
};
use aiden_xtask::paths::Repo;

fn run_rules(files: &[(&str, &str)], baseline: &[BaselineEntry]) -> Vec<String> {
    let owned: Vec<(String, String)> = files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect();
    let res = check_rune_rules(&owned, baseline, RUNE_BASELINE_PATH).unwrap_or_else(|e| panic!("rune rules: {e}"));
    res.problems.into_iter().map(|p| format!("{}:{} {} {}", p.file, p.line, p.rule, p.message)).collect()
}

#[test]
fn motion_check_flags_el_h_zero_virtual_rows_without_whole_rows_and_unfilled_sticky_top() {
    let bad = r#"
pub fn view() {
    let a = el().key("fold").h(0.0).clip_rounded(0.0);
    let b = col().key("rows").growth(GrowthSpec::default()).virtual_rows(10, 40.0, |_, _| "", |_, _| col());
    let b_nested = col().key("outer").growth(GrowthSpec::default()).virtual_rows(
        10,
        40.0,
        |_, _| "",
        |_, _| col().growth(GrowthSpec::default()).virtual_rows(2, 20.0, |_, _| "", |_, _| col()).whole_rows(),
    );
    let c = row().key("head").sticky_top(0.0);
    let d = row().key("head2").sticky_top(0.0).fill(Color::TRANSPARENT);
    let mut e = el().w_full();
    let extra = col().w_full();
    e = e.h(0.0).opacity(0.0);
    let _ = extra;
}
"#;
    let good = r#"
pub fn view() {
    // el().h(0.0) inside comment is ignored
    let doc = ".sticky_top(0.0)";
    let a = col().key("fold").h(0.0).clip_rounded(0.0);
    let sr = el().key("sr").role("status").w(0.0).h(0.0);
    let b = col().key("rows").growth(GrowthSpec::default()).virtual_rows(10, 40.0, |_, _| "", |_, _| col()).whole_rows();
    let c = row().key("head").fill(p.background).sticky_top(0.0);
    let mut d = row().fill(p.surface);
    d = d.sticky_top(12.0);
    for _ in 0..1 {
        let _ = el();
    }
    let status = text("done").role("status").h(0.0);
    let _ = (doc, a, sr, b, c, d, status);
}
#[cfg(test)]
mod tests {
    fn t() { let _ = row().sticky_top(0.0); }
}
"#;
    let problems = run_rules(&[("rust/features/demo/src/bad.rs", bad), ("rust/features/demo/src/good.rs", good)], &[]);
    assert_eq!(problems.len(), 6, "{problems:?}");
    assert!(problems.iter().all(|p| p.starts_with("rust/features/demo/src/bad.rs:")));
    assert!(problems.iter().filter(|p| p.contains("motion-check") && p.contains("el()")).count() == 2);
    assert!(problems.iter().filter(|p| p.contains("whole_rows")).count() == 2);
    assert!(problems.iter().filter(|p| p.contains("sticky_top")).count() == 2);
}

#[test]
fn text_clip_flags_tight_mono_line_height_with_truncate_fade_or_live_text() {
    let src = r#"
fn live_text_rows() -> Vec<String> { Vec::new() }
pub fn view() {
    let bad1 = text("abc").font(t.code.lh(t.code.size * 1.15)).truncate_fade(12.0);
    let bad2 = live_text("abc").font(TextStyle::new(12.0, w).mono().lh(14.0));
    let tight = t.code.lh(t.code.size);
    let bad3 = text("abc").font(tight).truncate_fade(8.0);
    let ok1 = text("abc").font(t.code.lh(t.code.size * 1.35)).truncate_fade(12.0);
    let ok2 = live_text("abc").font(TextStyle::new(12.0, w).mono().lh(16.0));
    let ok3 = text("abc").font(t.small.lh(t.small.size)).truncate_fade(8.0);
    let _ = (bad1, bad2, bad3, ok1, ok2, ok3);
}
"#;
    let problems = run_rules(&[("rust/features/demo/src/text.rs", src)], &[]);
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems.iter().all(|p| p.contains("text-clip")));
}

#[test]
fn dialog_size_flags_ad_hoc_dimensions_and_cites_real_aiden_presets() {
    let bad = r#"
pub fn modal() {
    let a = col().role("dialog").w(420.0);
    let b = col().role("alertdialog").max_w(520.0);
    let c = col().role("dialog").w(DialogSize::Default.width(vw)).h(600.0);
    let ok_preset = col().role("dialog").w(DialogSize::Large.width(vw));
    let ok_small = col().role("dialog").w(320.0);
    let ok_unrelated = text("copy").max_w(672.0);
    let _ = (a, b, c, ok_preset, ok_small, ok_unrelated);
}
"#;
    let problems = run_rules(
        &[
            ("rust/features/demo/src/modal.rs", bad),
            (
                "rust/crates/aiden-ui/src/components/overlay.rs",
                "pub fn f() { let _ = col().role(\"dialog\").w(440.0); }",
            ),
        ],
        &[],
    );
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems[0].contains("Default, Large, Wide, Full"), "{problems:?}");
    assert!(!problems[0].contains("Normal"), "{problems:?}");
    assert!(problems.iter().any(|p| p.contains(".h(600.0)")), "{problems:?}");
}

#[test]
fn inline_escapes_and_down_only_baselines_work() {
    let src = r#"
pub fn modal() {
    // dialog-size: ok matches compact picker popover
    let a = col().role("dialog").w(420.0);
    let a_url = col().role("dialog").label("https://example.com").w(420.0); // dialog-size: ok url before comment
    let b = row().sticky_top(0.0); // check-aiden-rules: allow motion-check backdrop provided by parent
    // check-aiden-rules: allow dialog-size
    let c = col().role("dialog").w(480.0);
    let _ = (a, a_url, b, c);
}
"#;
    let owned = vec![("rust/features/demo/src/esc.rs".to_owned(), src.to_owned())];
    let res = check_rune_rules(&owned, &[], RUNE_BASELINE_PATH).unwrap();
    assert_eq!(res.allowances, 3, "{res:?}");
    assert_eq!(res.problems.len(), 1, "{res:?}");
    assert!(res.problems[0].message.contains("inline allowance needs a reason"));

    // Down-only baseline: matches at 1, fails on growth to 2, fails when stale at 0.
    let raw = "pub fn modal() { let _ = col().role(\"dialog\").w(420.0); }\n";
    let baseline = parse_baseline("dialog-size rust/features/demo/src/m.rs 1\n", RUNE_BASELINE_PATH).unwrap();
    let ok =
        check_rune_rules(&[("rust/features/demo/src/m.rs".to_owned(), raw.to_owned())], &baseline, RUNE_BASELINE_PATH)
            .unwrap();
    assert!(ok.problems.is_empty(), "{ok:?}");

    let grown = format!("{raw}pub fn modal2() {{ let _ = col().role(\"dialog\").w(460.0); }}\n");
    let fail =
        check_rune_rules(&[("rust/features/demo/src/m.rs".to_owned(), grown)], &baseline, RUNE_BASELINE_PATH).unwrap();
    assert_eq!(fail.problems.len(), 2, "{fail:?}");

    let clean = "pub fn modal() { let _ = col().role(\"dialog\").w(DialogSize::Default.width(vw)); }\n";
    let stale = check_rune_rules(
        &[("rust/features/demo/src/m.rs".to_owned(), clean.to_owned())],
        &baseline,
        RUNE_BASELINE_PATH,
    )
    .unwrap();
    assert_eq!(stale.problems.len(), 1, "{stale:?}");
    assert!(stale.problems[0].message.contains("stale baseline entry — remove it"));

    // Partial shrink (`0 < count < max`) must also fail and prompt lowering max.
    let loose_baseline = parse_baseline("dialog-size rust/features/demo/src/m.rs 2\n", RUNE_BASELINE_PATH).unwrap();
    let loose = check_rune_rules(
        &[("rust/features/demo/src/m.rs".to_owned(), raw.to_owned())],
        &loose_baseline,
        RUNE_BASELINE_PATH,
    )
    .unwrap();
    assert_eq!(loose.problems.len(), 1, "{loose:?}");
    assert!(loose.problems[0].message.contains("lower max to 1"), "{loose:?}");
}

#[test]
fn staged_aiden_rules_checks_staged_rust_ui_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        let st = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    };
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    git(&["init", "-q"]);
    write("scripts/aiden-rules-allowlist.json", "[]\n");
    write(RUNE_BASELINE_PATH, "");
    git(&["add", "-A"]);
    git(&["commit", "-q", "--no-verify", "-m", "base"]);

    write("rust/features/demo/src/view.rs", "pub fn f() { let _ = row().sticky_top(0.0); }\n");
    git(&["add", "-A"]);
    let res = check_staged(&Repo::at(root)).unwrap();
    assert_eq!(res.problems.len(), 1, "{res:?}");
    assert_eq!(res.problems[0].rule, "motion-check");
}

#[test]
fn no_persistent_backdrop_blur_flags_new_blur_and_respects_comments_tests_and_escapes() {
    let src = r#"
pub fn view() {
    // .backdrop_blur(12.0) in comment ignored
    let doc = ".backdrop_blur(12.0)";
    let bad = el().fill(p.glass).backdrop_blur(12.0);
    // no-persistent-backdrop-blur: ok transient popover
    let ok = el().fill(p.popover).backdrop_blur(24.0);
    let _ = (doc, bad, ok);
}
#[cfg(test)]
mod tests {
    fn t() { let _ = el().backdrop_blur(12.0); }
}
"#;
    let problems = run_rules(&[("rust/features/demo/src/blur.rs", src)], &[]);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("no-persistent-backdrop-blur"), "{problems:?}");
}

#[test]
fn this_workspace_passes_rune_rules() {
    let res = check_repo(&Repo::from_build()).unwrap();
    assert_eq!(res.problems, Vec::new());
}
