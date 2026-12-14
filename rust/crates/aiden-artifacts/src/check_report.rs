//! Shared check-report formatter (`main/services/check-report.ts`).

use crate::markup_edits::{safe_cut_byte_index, utf16_len};

/// `CHECK_REPORT_MAX_FINDINGS`.
pub const CHECK_REPORT_MAX_FINDINGS: usize = 10;
/// `CHECK_REPORT_MAX_CHARS`.
pub const CHECK_REPORT_MAX_CHARS: usize = 3_000;

const MAX_UNCHECKED_CHARS: usize = 600;
const MIN_FINDING_CHARS: usize = 80;

/// Input to [`format_check_report`].
#[derive(Debug, Clone, Default)]
pub struct CheckReport<'a> {
    /// What was checked, such as `"Visual check"` or `"Page check"`.
    pub label: &'a str,
    /// Problems to fix, one sentence each.
    pub findings: &'a [String],
    /// What to do once they are fixed.
    pub fix: &'a str,
    /// What could not be checked.
    pub unchecked: &'a [String],
    /// Said after `"no problems found"` when nothing is wrong.
    pub clean: Option<&'a str>,
}

/// `clippedUnicode(value, maxCodeUnits, "…")`.
pub fn clipped_unicode(value: &str, max_code_units: usize) -> String {
    if utf16_len(value) <= max_code_units {
        return value.to_owned();
    }
    let keep = max_code_units.saturating_sub(1);
    let end = safe_cut_byte_index(value, keep);
    format!("{}…", &value[..end])
}

fn finding_cap(lengths: &[usize], budget: isize) -> Option<usize> {
    let mut sorted = lengths.to_vec();
    sorted.sort_unstable();
    let mut left = budget;
    for (index, &len) in sorted.iter().enumerate() {
        let remaining = (sorted.len() - index) as isize;
        let share = left.div_euclid(remaining);
        if (len as isize) > share {
            return Some(share.max(MIN_FINDING_CHARS as isize) as usize);
        }
        left -= len as isize;
    }
    None
}

/// `formatCheckReport(report)`.
pub fn format_check_report(report: &CheckReport<'_>) -> String {
    let mut head: Vec<String> = Vec::new();
    let mut tail: Vec<String> = Vec::new();
    let count = report.findings.len();
    let shown = &report.findings[..count.min(CHECK_REPORT_MAX_FINDINGS)];
    if count > 0 {
        let plural = if count == 1 { "" } else { "s" };
        head.push(format!("{}: {count} problem{plural} found. {}", report.label, report.fix));
        if count > CHECK_REPORT_MAX_FINDINGS {
            tail.push(format!("- …and {} more", count - CHECK_REPORT_MAX_FINDINGS));
        }
    } else if let Some(clean) = report.clean.filter(|s| !s.is_empty()) {
        head.push(format!("{}: no problems found; {clean}.", report.label));
    } else {
        head.push(format!("{}: no problems found.", report.label));
    }
    if !report.unchecked.is_empty() {
        let joined = format!("Not checked: {}.", report.unchecked.join("; "));
        tail.push(clipped_unicode(&joined, MAX_UNCHECKED_CHARS));
    }
    let fixed: usize = head.iter().chain(tail.iter()).map(|line| utf16_len(line) + 1).sum::<usize>() + shown.len() * 3;
    let lengths: Vec<usize> = shown.iter().map(|f| utf16_len(f)).collect();
    let cap = finding_cap(&lengths, CHECK_REPORT_MAX_CHARS as isize - fixed as isize);
    let findings: Vec<String> = shown
        .iter()
        .map(|f| {
            let body = match cap {
                Some(limit) => clipped_unicode(f, limit),
                None => f.clone(),
            };
            format!("- {body}")
        })
        .collect();
    let mut lines = Vec::with_capacity(head.len() + findings.len() + tail.len());
    lines.extend(head);
    lines.extend(findings);
    lines.extend(tail);
    let text = format!("\n{}", lines.join("\n"));
    clipped_unicode(&text, CHECK_REPORT_MAX_CHARS)
}
