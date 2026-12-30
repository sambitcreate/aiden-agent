//! Reviewed differences between a Rust render and its React reference.
//!
//! [`assert_story`](super::assert_story) always compares with React first, at the limits of
//! [`PixelReport::passes`](super::PixelReport::passes). Rune and Chromium smooth edges
//! differently, so many right pictures miss those limits by a few edge pixels, and a test that is
//! always red says nothing. A story may therefore keep, in the testing crate,
//! `tests/golden/accepted/<story>/`:
//!
//! - `<variant>.png`: the Rust render a person compared with React's and found right. From then
//!   on the render must match this picture (text included, only the manifest's masks left out),
//!   so any later change of the app's look is red again.
//! - `accepted.json`: for each picture why it was accepted, and the fingerprint of the
//!   `reference.png` it was judged against; tree rows and rects that are different on purpose.
//!
//! None of it is a reference, and none of it hides anything: an entry without a reason, one
//! judged against another React picture and one that is no longer needed all fail.
//!
//! `AIDEN_UPDATE_GOLDENS=1` writes the pictures of failing stories, each with an empty reason: the
//! next normal run is red until somebody has looked at the old picture, the new one and React's,
//! and written the reason.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{PixelReport, Rect, TreeNode, rects_match};
use crate::Snap;

/// `accepted.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    /// Rows of the accessibility tree that only the Rust app has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree: Option<TreeDifference>,
    /// Rects that differ, by manifest key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    rects: BTreeMap<String, RectDifference>,
    /// Accepted pictures, by variant.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pictures: BTreeMap<String, Picture>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeDifference {
    /// `[role, name]` of each extra row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rust_only: Vec<(String, String)>,
    /// `[role, name, count]`: how many rows of that name only React's page holds, such as those of
    /// messages scrolled out of the window, which the Rust list does not build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    react_only: Vec<(String, String, usize)>,
    reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RectDifference {
    /// The Rust rect, `[x, y, w, h]`.
    rune: [f32; 4],
    reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Picture {
    /// [`fingerprint`] of the React `reference.png` it was judged against.
    react: String,
    reason: String,
}

/// A story's accepted differences.
#[derive(Debug)]
pub(super) struct Accepted {
    dir: PathBuf,
    record: Record,
    update: bool,
}

/// FNV-1a over the file's bytes: tells one reference picture from another.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

impl Accepted {
    /// The story's accepted differences under `dir`, none when there is no `accepted.json`.
    pub(super) fn load(dir: PathBuf, update: bool) -> Self {
        let path = dir.join("accepted.json");
        let record = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| panic!("malformed {}: {e}", path.display())),
            Err(_) => Record::default(),
        };
        Self { dir, record, update }
    }

    /// `tree` without the rows React does not have (each must be there once, and not in React's),
    /// and with the rows only React's page holds (exactly as many as written, where
    /// React has the first).
    pub(super) fn tree(&self, tree: serde_json::Value, react: &[TreeNode]) -> Result<serde_json::Value, String> {
        let Some(difference) = &self.record.tree else { return Ok(tree) };
        if difference.reason.trim().is_empty() {
            return Err("the accepted tree rows have no reason".to_owned());
        }
        let serde_json::Value::Array(mut rows) = tree else { return Ok(tree) };
        for (role, name) in &difference.rust_only {
            let is = |row: &serde_json::Value| row["role"] == **role && row["name"] == **name;
            if rows.iter().filter(|row| is(row)).count() != 1 {
                return Err(format!("the accepted row {role} {name:?} is not in the Rust tree once"));
            }
            if react.iter().any(|node| node.role == *role && node.name == *name) {
                return Err(format!("the accepted row {role} {name:?} is in React's tree too: remove it"));
            }
            rows.retain(|row| !is(row));
        }
        for (role, name, count) in &difference.react_only {
            let is = |row: &serde_json::Value| row["role"] == **role && row["name"] == **name;
            let ours = rows.iter().filter(|row| is(row)).count();
            let theirs = react.iter().filter(|node| node.role == *role && node.name == *name).count();
            if *count == 0 || theirs != ours + count {
                return Err(format!(
                    "{role} {name:?} is {theirs} times in React's tree and {ours} times in the Rust tree, \
                     not {count} apart"
                ));
            }
            // Where React has the first of them: behind the rows that come before it there.
            let named = react.iter().filter(|node| !node.name.is_empty());
            let mut before = named.take_while(|node| !(node.role == *role && node.name == *name)).peekable();
            let mut at = 0;
            while let (Some(next), Some(row)) = (before.peek(), rows.get(at)) {
                if row["role"] == *next.role && row["name"] == *next.name {
                    before.next();
                }
                at += 1;
            }
            let row = serde_json::json!({ "role": role, "name": name });
            rows.splice(at..at, std::iter::repeat_n(row, *count));
        }
        Ok(serde_json::Value::Array(rows))
    }

    /// Whether `rect` is right for `key`: React's, or the accepted one while they differ.
    pub(super) fn rect(&self, key: &str, rect: Rect, react: Rect, text: bool) -> Result<(), String> {
        let same = rects_match(rect, react, text);
        let Some(difference) = self.record.rects.get(key) else {
            return if same { Ok(()) } else { Err(format!("{key}: rune {rect:?} vs react {react:?}")) };
        };
        let [x, y, w, h] = difference.rune;
        if same {
            Err(format!("{key}: matches React again: remove the accepted rect"))
        } else if difference.reason.trim().is_empty() {
            Err(format!("{key}: the accepted rect has no reason"))
        } else if rects_match(rect, Rect { x, y, w, h }, text) {
            Ok(())
        } else {
            Err(format!("{key}: rune {rect:?} vs accepted {:?} (react {react:?})", difference.rune))
        }
    }

    /// Whether the render of `variant` is right: within the limits against React's picture
    /// (`report`, `reference`), or the same as the accepted picture. `mask` is the manifest's.
    pub(super) fn picture(
        &mut self,
        variant: &str,
        snap: &Snap,
        reference: &Path,
        report: &Result<PixelReport, String>,
        mask: &[bool],
    ) -> Result<(), String> {
        let path = self.dir.join(format!("{variant}.png"));
        let entry = self.record.pictures.get(variant).cloned();
        if report.as_ref().is_ok_and(PixelReport::passes) {
            if entry.is_none() && !path.exists() {
                return Ok(());
            }
            if self.update {
                self.record.pictures.remove(variant);
                return self.save(|| std::fs::remove_file(&path));
            }
            return Err(format!("matches React within the limits again: remove {}", path.display()));
        }
        let react = std::fs::read(reference).map(|bytes| fingerprint(&bytes)).map_err(|e| e.to_string())?;
        let problem = match &entry {
            None => format!("differs from React: {report:?}"),
            Some(entry) if entry.react != react => {
                format!("{} was judged against another React picture", path.display())
            }
            Some(entry) => match super::compare_with_file(snap, &path, Some(mask)) {
                None => format!("{} is not readable", path.display()),
                Some(Ok(own)) if own.passes() => {
                    if entry.reason.trim().is_empty() && !self.update {
                        return Err(format!(
                            "{} has no reason: compare it with React's picture, then say in accepted.json why it \
                             is right",
                            path.display()
                        ));
                    }
                    println!("aiden-rune-test: {variant} differs from React, accepted: {}", entry.reason);
                    return Ok(());
                }
                Some(own) => {
                    format!("differs from the accepted {}: {own:?} (against React: {report:?})", path.display())
                }
            },
        };
        if self.update {
            self.record.pictures.insert(variant.to_owned(), Picture { react, reason: String::new() });
            println!("aiden-rune-test: {problem}; wrote {}, its reason is yours to write", path.display());
            return self.save(|| snap.write_png(&path));
        }
        Err(problem)
    }

    /// Writes the picture change and then `accepted.json`.
    fn save(&self, picture: impl FnOnce() -> std::io::Result<()>) -> Result<(), String> {
        let write = || {
            std::fs::create_dir_all(&self.dir)?;
            picture()?;
            let text = serde_json::to_string_pretty(&self.record).map_err(std::io::Error::other)?;
            std::fs::write(self.dir.join("accepted.json"), text + "\n")
        };
        write().map_err(|e| format!("cannot write under {}: {e}", self.dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: f64 = 0.985;

    fn snap(grey: u8) -> Snap {
        Snap { width: 16, height: 16, rgba: [grey, grey, grey, 255].repeat(256) }
    }

    struct Case {
        root: PathBuf,
    }

    impl Case {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("aiden-accepted-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            snap(10).write_png(&root.join("reference.png")).unwrap();
            Self { root }
        }

        fn check(&self, grey: u8, update: bool) -> Result<(), String> {
            let snap = snap(grey);
            let report = super::super::pixel_report(&snap, &self.root, None).unwrap();
            Accepted::load(self.root.join("story"), update).picture(
                "light",
                &snap,
                &self.root.join("reference.png"),
                &report,
                &[],
            )
        }

        fn write_reason(&self, reason: &str) {
            let path = self.root.join("story/accepted.json");
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(r#""reason": """#), "{text}");
            std::fs::write(&path, text.replace(r#""reason": """#, &format!(r#""reason": "{reason}""#))).unwrap();
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.root));
        }
    }

    #[test]
    fn a_picture_within_the_limits_needs_nothing_and_another_is_red() {
        let case = Case::new("plain");
        assert_eq!(case.check(10, false), Ok(()));
        assert!(case.check(200, false).unwrap_err().contains("differs from React"));
        assert!(!case.root.join("story").exists(), "nothing is written without the update variable");
    }

    #[test]
    fn a_written_picture_is_red_until_somebody_gives_the_reason() {
        let case = Case::new("reason");
        assert_eq!(case.check(200, true), Ok(()));
        assert!(case.check(200, false).unwrap_err().contains("has no reason"));
        case.write_reason("edges");
        assert_eq!(case.check(200, false), Ok(()));
        // An update keeps what is still right.
        assert_eq!(case.check(200, true), Ok(()));
    }

    #[test]
    fn a_change_after_the_acceptance_is_red_and_an_update_asks_for_the_reason_again() {
        let case = Case::new("change");
        case.check(200, true).unwrap();
        case.write_reason("edges");
        assert!(case.check(120, false).unwrap_err().contains("differs from the accepted"));
        assert_eq!(case.check(120, true), Ok(()));
        assert!(case.check(120, false).unwrap_err().contains("has no reason"));
    }

    #[test]
    fn an_acceptance_ends_with_its_react_picture_and_when_it_is_not_needed() {
        let case = Case::new("ends");
        case.check(200, true).unwrap();
        case.write_reason("edges");
        assert!(case.check(10, false).unwrap_err().contains("matches React within the limits again"));
        snap(30).write_png(&case.root.join("reference.png")).unwrap();
        assert!(case.check(200, false).unwrap_err().contains("another React picture"));
        assert_eq!(case.check(30, true), Ok(()));
        assert!(!case.root.join("story/light.png").exists(), "an update removes what is not needed");
        assert_eq!(case.check(30, false), Ok(()));
    }

    fn with(record: serde_json::Value) -> Accepted {
        Accepted { dir: PathBuf::new(), record: serde_json::from_value(record).unwrap(), update: false }
    }

    #[test]
    fn only_the_named_extra_rows_leave_the_tree() {
        let tree = serde_json::json!([{"role": "status", "name": "3 found"}, {"role": "button", "name": "Close"}]);
        let react = [TreeNode { role: "button".into(), name: "Close".into(), states: vec![] }];
        let accepted = with(serde_json::json!({"tree": {"rust_only": [["status", "3 found"]], "reason": "named"}}));
        assert_eq!(
            accepted.tree(tree.clone(), &react).unwrap(),
            serde_json::json!([{"role": "button", "name": "Close"}])
        );
        let gone = with(serde_json::json!({"tree": {"rust_only": [["status", "4 found"]], "reason": "named"}}));
        assert!(gone.tree(tree.clone(), &react).unwrap_err().contains("not in the Rust tree once"));
        let shared = with(serde_json::json!({"tree": {"rust_only": [["button", "Close"]], "reason": "named"}}));
        assert!(shared.tree(tree, &react).unwrap_err().contains("in React's tree too"));
    }

    #[test]
    fn only_the_written_number_of_react_rows_joins_the_tree_in_reacts_order() {
        let row = |role: &str, name: &str| serde_json::json!({"role": role, "name": name});
        let node = |role: &str, name: &str| TreeNode { role: role.into(), name: name.into(), states: vec![] };
        let (close, title) = (row("button", "Close"), row("heading", "Chat"));
        let tree = serde_json::json!([title, row("generic", ""), close]);
        let react = [
            node("heading", "Chat"),
            node("generic", ""),
            node("button", "Close"),
            node("button", "Close"),
            node("button", "2 percent"),
        ];
        let accept =
            |rows: serde_json::Value| with(serde_json::json!({"tree": {"react_only": rows, "reason": "named"}}));
        let joined = accept(serde_json::json!([["button", "Close", 1], ["button", "2 percent", 1]]));
        assert_eq!(
            joined.tree(tree.clone(), &react).unwrap(),
            serde_json::json!([title, close, row("generic", ""), close, row("button", "2 percent")])
        );
        for (name, count) in [("Close", 0), ("Close", 2), ("2 percent", 2), ("Open", 1)] {
            let accepted = accept(serde_json::json!([["button", name, count]]));
            assert!(accepted.tree(tree.clone(), &react).unwrap_err().contains("apart"), "{name} {count}");
        }
    }

    #[test]
    fn an_accepted_rect_must_still_differ_and_still_be_the_same() {
        let rect = |h: f32| Rect { x: 0.0, y: 0.0, w: 10.0, h };
        let accepted = with(serde_json::json!({"rects": {"nav": {"rune": [0.0, 0.0, 10.0, 20.0], "reason": "rows"}}}));
        assert_eq!(accepted.rect("nav", rect(20.0), rect(10.0), false), Ok(()));
        assert!(accepted.rect("nav", rect(30.0), rect(10.0), false).unwrap_err().contains("vs accepted"));
        assert!(accepted.rect("nav", rect(10.0), rect(10.0), false).unwrap_err().contains("matches React again"));
        assert_eq!(accepted.rect("page", rect(10.0), rect(10.0), false), Ok(()));
        assert!(accepted.rect("page", rect(20.0), rect(10.0), false).is_err());
    }

    #[test]
    fn the_react_limits_are_the_written_ones() {
        assert!(PixelReport { max_delta_e: 2.0, over: 0, ssim: LIMIT }.passes());
        assert!(!PixelReport { max_delta_e: 2.1, over: 1, ssim: 1.0 }.passes());
        assert!(!PixelReport { max_delta_e: 0.0, over: 0, ssim: LIMIT - 0.001 }.passes());
    }
}
