//! A small JUnit reader and writer: enough for nextest's report and the `cargo test` fallback.

/// One test case's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// Suite (binary id, `<crate>::<binary>`).
    pub suite: String,
    /// Test path inside the binary (`module::function`).
    pub name: String,
    /// Passed, failed or skipped.
    pub outcome: Outcome,
}

/// A case outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Ran and passed.
    Passed,
    /// Ran and failed.
    Failed,
    /// Did not run (`#[ignore]`).
    Skipped,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(unescape(&tag[start..end]))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Parse `<testsuite name>` / `<testcase name classname>` with `<failure>`, `<error>` or
/// `<skipped>` children.
pub fn parse(xml: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut suite = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..=end];
        if tag.starts_with("<testsuite ") {
            suite = attr(tag, "name").unwrap_or_default();
        } else if tag.starts_with("<testcase ") {
            let name = attr(tag, "name").unwrap_or_default();
            let case_suite = attr(tag, "classname").unwrap_or_else(|| suite.clone());
            let self_closing = tag.ends_with("/>");
            let mut outcome = Outcome::Passed;
            if !self_closing {
                let body_end = rest.find("</testcase>").unwrap_or(rest.len());
                let body = &rest[end + 1..body_end];
                if body.contains("<failure") || body.contains("<error") {
                    outcome = Outcome::Failed;
                } else if body.contains("<skipped") {
                    outcome = Outcome::Skipped;
                }
            }
            cases.push(Case { suite: case_suite, name, outcome });
        }
        rest = &rest[end + 1..];
    }
    cases
}

/// Write a JUnit document (one `<testsuite>` per suite, in first-seen order).
pub fn write(cases: &[Case]) -> String {
    let mut suites: Vec<&str> = Vec::new();
    for case in cases {
        if !suites.contains(&case.suite.as_str()) {
            suites.push(&case.suite);
        }
    }
    let failures = cases.iter().filter(|c| c.outcome == Outcome::Failed).count();
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(&format!("<testsuites name=\"aiden-xtask\" tests=\"{}\" failures=\"{failures}\">", cases.len()));
    out.push('\n');
    for suite in suites {
        let in_suite: Vec<_> = cases.iter().filter(|c| c.suite == suite).collect();
        let failed = in_suite.iter().filter(|c| c.outcome == Outcome::Failed).count();
        out.push_str(&format!(
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{failed}\">",
            escape(suite),
            in_suite.len()
        ));
        out.push('\n');
        for case in in_suite {
            let open = format!("    <testcase name=\"{}\" classname=\"{}\"", escape(&case.name), escape(&case.suite));
            match case.outcome {
                Outcome::Passed => {
                    out.push_str(&format!("{open}/>"));
                    out.push('\n');
                }
                Outcome::Failed => {
                    out.push_str(&format!("{open}>\n      <failure message=\"failed\"/>\n    </testcase>"));
                    out.push('\n');
                }
                Outcome::Skipped => {
                    out.push_str(&format!("{open}>\n      <skipped/>\n    </testcase>"));
                    out.push('\n');
                }
            }
        }
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

/// Parse libtest's `test <path> ... ok|FAILED|ignored` lines for one binary.
pub fn from_libtest(suite: &str, output: &str) -> Vec<Case> {
    output
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("test ")?;
            let (name, result) = rest.rsplit_once(" ... ")?;
            let outcome = match result.trim() {
                "ok" => Outcome::Passed,
                "FAILED" => Outcome::Failed,
                r if r.starts_with("ignored") => Outcome::Skipped,
                _ => return None,
            };
            Some(Case { suite: suite.to_owned(), name: name.trim().to_owned(), outcome })
        })
        .collect()
}
