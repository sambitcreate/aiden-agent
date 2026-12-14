//! Ports main/services/web-extract-core.ts and renderer/shared/web-extract.ts: `web_fetch`
//! extract mode's typed values read off a fetched page, and the bounded recap a completed step
//! carries to the transcript and to paired phones.
//!
//! A small extraction model proposes a value and a confidence for each named field. Aiden then
//! checks every value against the page itself, so a value the model did not read from the page
//! can never come back as `extracted`, and every extracted value carries the page line it came
//! from. Offsets here are in Unicode scalar values (TS counts UTF-16 units); every search, slice
//! and citation uses the same unit, so the located spans and the 200-character citation budget
//! (counted in code points in TS too) agree.

use std::sync::LazyLock;

use aiden_approvals::text::{js_trim, slice_utf16, utf16_len};
use aiden_json::{Object, Value, json};
use aiden_web::extract_model::{ExtractErrorKind, ExtractModel, ExtractModelError, ExtractModelRequest};

/// `WEB_EXTRACT_RECAP_VERSION`.
pub const WEB_EXTRACT_RECAP_VERSION: f64 = 1.0;
/// `WEB_EXTRACT_MAX_FIELDS`.
pub const WEB_EXTRACT_MAX_FIELDS: usize = 16;
/// `WEB_EXTRACT_MAX_SOURCE_LINE_CHARS` (code points).
pub const WEB_EXTRACT_MAX_SOURCE_LINE_CHARS: usize = 200;
/// `WEB_EXTRACT_MAX_RECAP_VALUE_CHARS` (code points).
pub const WEB_EXTRACT_MAX_RECAP_VALUE_CHARS: usize = 200;
/// `WEB_EXTRACT_MAX_RECAP_HOST_CHARS`.
pub const WEB_EXTRACT_MAX_RECAP_HOST_CHARS: usize = 253;
/// `WEB_EXTRACT_CONFIDENCE_THRESHOLD`: pi-web-access measured no wrong value at or above 0.80.
pub const WEB_EXTRACT_CONFIDENCE_THRESHOLD: f64 = 0.8;
/// `WEB_EXTRACT_MAX_INSTRUCTION_CHARS`.
pub const WEB_EXTRACT_MAX_INSTRUCTION_CHARS: usize = 500;
/// `WEB_EXTRACT_FIELD_TYPE_HINT`.
pub const WEB_EXTRACT_FIELD_TYPE_HINT: &str =
    "text, number, integer, date, time, datetime, duration[.unit], list[.number|.date]";
const MAX_SHOWN_VALUE_CHARS: usize = 1_000;

#[allow(clippy::expect_used, reason = "constant patterns; every one is exercised by the web_fetch parity cases")]
fn re(pattern: &str) -> fancy_regex::Regex {
    fancy_regex::Regex::new(pattern).expect("static pattern")
}

#[allow(clippy::expect_used, reason = "constant patterns; every one is exercised by the web_fetch parity cases")]
fn plain_re(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("static pattern")
}

/// `WEB_EXTRACT_FIELD_NAME_PATTERN`.
pub fn is_web_extract_field_name(name: &str) -> bool {
    static NAME: LazyLock<regex::Regex> = LazyLock::new(|| plain_re("^[A-Za-z_][A-Za-z0-9_]{0,63}$"));
    NAME.is_match(name)
}

// ── Field specs ──────────────────────────────────────────────────────────

/// `WEB_EXTRACT_DURATION_UNITS`, smallest first.
const DURATION_UNITS: [&str; 7] = ["seconds", "minutes", "hours", "days", "weeks", "months", "years"];

/// `WebExtractFieldSpec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    /// `text`, `number`, `date`, `time`, `datetime`, `duration` or `list`.
    pub kind: &'static str,
    /// `integer: true`.
    pub integer: bool,
    /// A duration's unit.
    pub unit: Option<&'static str>,
    /// A list's item type (`text`, `number`, `date`).
    pub items: Option<&'static str>,
    /// What to find.
    pub instructions: Option<String>,
}

impl FieldSpec {
    fn of(kind: &'static str) -> Self {
        Self { kind, integer: false, unit: None, items: None, instructions: None }
    }

    /// The spec as the extraction model receives it.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("type", Value::from(self.kind));
        if self.integer {
            out.insert("integer", Value::Bool(true));
        }
        if let Some(unit) = self.unit {
            out.insert("unit", Value::from(unit));
        }
        if let Some(items) = self.items {
            out.insert("items", Value::from(items));
        }
        if let Some(instructions) = &self.instructions {
            out.insert("instructions", Value::from(instructions.as_str()));
        }
        Value::Object(out)
    }
}

/// `parseWebExtractFields`: the model-supplied `fields` map, `"type"` or `"type: what to find"`
/// per field. An invalid map fails the call before anything is fetched.
pub fn parse_web_extract_fields(fields: Option<&Value>) -> Result<Vec<(String, FieldSpec)>, String> {
    let Some(entries) = fields.and_then(Value::as_object) else {
        return Err("fields must map each name to a type, such as \"number: Pro plan monthly price\".".to_owned());
    };
    if entries.is_empty() || entries.len() > WEB_EXTRACT_MAX_FIELDS {
        return Err(format!("fields must list 1 to {WEB_EXTRACT_MAX_FIELDS} fields."));
    }
    let mut specs = Vec::new();
    for (name, raw) in entries.iter() {
        if !is_web_extract_field_name(name) {
            return Err(format!(
                "Field name \"{}\" must start with a letter or underscore and use at most 64 letters, digits or underscores.",
                slice_utf16(name, 64)
            ));
        }
        let Some(raw) = raw.as_str() else {
            return Err(format!("Field {name} must be a string such as \"number\" or \"date: when it ships\"."));
        };
        let (type_text, instructions) = match raw.find(':') {
            Some(colon) => (js_trim(&raw[..colon]), js_trim(&raw[colon + 1..])),
            None => (js_trim(raw), ""),
        };
        if utf16_len(instructions) > WEB_EXTRACT_MAX_INSTRUCTION_CHARS {
            return Err(format!(
                "Field {name} describes what to find in more than {WEB_EXTRACT_MAX_INSTRUCTION_CHARS} characters."
            ));
        }
        let mut parts = type_text.split('.');
        let (base, sub, extra) = (parts.next().unwrap_or_default(), parts.next(), parts.next());
        let spec = match (base, sub) {
            ("text" | "number" | "date" | "time" | "datetime" | "duration", None) => Some(FieldSpec::of(
                ["text", "number", "date", "time", "datetime", "duration"]
                    .into_iter()
                    .find(|k| *k == base)
                    .unwrap_or("text"),
            )),
            ("integer", None) => Some(FieldSpec { integer: true, ..FieldSpec::of("number") }),
            ("list", None) => Some(FieldSpec { items: Some("text"), ..FieldSpec::of("list") }),
            ("duration", Some(unit)) => DURATION_UNITS
                .into_iter()
                .find(|u| *u == unit)
                .map(|unit| FieldSpec { unit: Some(unit), ..FieldSpec::of("duration") }),
            ("list", Some("number")) => Some(FieldSpec { items: Some("number"), ..FieldSpec::of("list") }),
            ("list", Some("date")) => Some(FieldSpec { items: Some("date"), ..FieldSpec::of("list") }),
            _ => None,
        };
        let Some(mut spec) = spec.filter(|_| extra.is_none()) else {
            return Err(format!(
                "Field {name} has unknown type \"{}\"; use {WEB_EXTRACT_FIELD_TYPE_HINT}.",
                slice_utf16(type_text, 40)
            ));
        };
        if !instructions.is_empty() {
            spec.instructions = Some(instructions.to_owned());
        }
        specs.push((name.to_owned(), spec));
    }
    Ok(specs)
}

// ── Status from the model's answer ───────────────────────────────────────

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

fn real_date(year: i64, month: i64, day: i64) -> bool {
    (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

/// `Number(text)` for a run of ASCII digits (empty is 0).
fn digits_number(text: &str) -> f64 {
    if text.is_empty() { 0.0 } else { text.parse().unwrap_or(f64::NAN) }
}

fn real_time(text: &str) -> bool {
    let parts: Vec<f64> = text.split(':').map(digits_number).collect();
    let (hours, minutes, seconds) = (
        parts.first().copied().unwrap_or(99.0),
        parts.get(1).copied().unwrap_or(99.0),
        parts.get(2).copied().unwrap_or(0.0),
    );
    hours <= 23.0 && minutes <= 59.0 && seconds <= 59.0
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IsoDate {
    year: i64,
    month: i64,
    day: i64,
}

fn iso_date(value: &str) -> Option<IsoDate> {
    static ISO: LazyLock<regex::Regex> = LazyLock::new(|| plain_re("^([0-9]{4})-([0-9]{2})-([0-9]{2})$"));
    let captures = ISO.captures(value)?;
    let number = |i: usize| captures[i].parse::<i64>().unwrap_or(0);
    let (year, month, day) = (number(1), number(2), number(3));
    real_date(year, month, day).then_some(IsoDate { year, month, day })
}

fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}

/// `matchesType`: the value has the field's type; dates and times must also exist.
fn matches_type(kind: &str, integer: bool, items: Option<&str>, value: &Value) -> bool {
    match kind {
        "text" => value.as_str().is_some_and(|s| !js_trim(s).is_empty()),
        "number" => finite_number(value).is_some_and(|n| !integer || n.fract() == 0.0),
        "duration" => finite_number(value).is_some_and(|n| n >= 0.0),
        "date" => value.as_str().is_some_and(|s| iso_date(s).is_some()),
        "time" => {
            static TIME: LazyLock<regex::Regex> = LazyLock::new(|| plain_re("^[0-9]{2}:[0-9]{2}(:[0-9]{2})?$"));
            value.as_str().is_some_and(|s| TIME.is_match(s) && real_time(s))
        }
        "datetime" => {
            static DATETIME: LazyLock<regex::Regex> = LazyLock::new(|| {
                plain_re(
                    "^([0-9]{4}-[0-9]{2}-[0-9]{2})T([0-9]{2}:[0-9]{2}(?::[0-9]{2})?)(?:\\.[0-9]+)?(?:Z|[+-]([0-9]{2}:[0-9]{2}))?$",
                )
            });
            value.as_str().and_then(|s| DATETIME.captures(s)).is_some_and(|c| {
                iso_date(&c[1]).is_some() && real_time(&c[2]) && c.get(3).is_none_or(|zone| real_time(zone.as_str()))
            })
        }
        "list" => value
            .as_array()
            .is_some_and(|list| list.iter().all(|item| matches_type(items.unwrap_or("text"), false, None, item))),
        _ => false,
    }
}

fn spec_matches(spec: &FieldSpec, value: &Value) -> bool {
    matches_type(spec.kind, spec.integer, spec.items, value)
}

enum Verdict {
    Extracted { value: Value, confidence: f64 },
    Uncertain { guess: Value, confidence: Option<f64> },
    Null,
}

fn verdict_for(spec: &FieldSpec, answer: Option<&Value>) -> Result<Verdict, ExtractErrorKind> {
    let Some(answer) = answer.and_then(Value::as_object) else { return Err(ExtractErrorKind::InvalidResponse) };
    // A missing value and an explicit null both mean "not on the page".
    let value = answer.get("value").cloned().unwrap_or(Value::Null);
    if value.is_null() {
        return Ok(Verdict::Null);
    }
    let confidence = answer.get("confidence").and_then(finite_number).filter(|c| (0.0..=1.0).contains(c));
    if let Some(confidence) = confidence
        && confidence >= WEB_EXTRACT_CONFIDENCE_THRESHOLD
        && spec_matches(spec, &value)
    {
        return Ok(Verdict::Extracted { value, confidence });
    }
    Ok(Verdict::Uncertain { guess: value, confidence })
}

// ── Finding a value on the page ──────────────────────────────────────────

/// JavaScript `\s`.
fn is_js_space(c: char) -> bool {
    aiden_approvals::text::is_js_whitespace(c)
}

fn is_word(c: Option<char>) -> bool {
    static WORD: LazyLock<regex::Regex> = LazyLock::new(|| plain_re("^[\\p{L}\\p{N}]$"));
    c.is_some_and(|c| WORD.is_match(c.encode_utf8(&mut [0; 4])))
}

fn is_mark(c: char) -> bool {
    static MARK: LazyLock<regex::Regex> = LazyLock::new(|| plain_re("^\\p{M}$"));
    MARK.is_match(c.encode_utf8(&mut [0; 4]))
}

/// `text.replace(/\s+/gu, " ")`.
fn collapse_spaces(text: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// `flat`: whitespace collapsed and trimmed.
fn flat(text: &str) -> String {
    js_trim(&collapse_spaces(text)).to_owned()
}

/// A span on one (possibly joined) line, in scalar offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Located {
    line: String,
    start: usize,
    end: usize,
}

struct Folded {
    text: Vec<char>,
    map: Vec<usize>,
    ends: Vec<usize>,
}

/// `fold`: NFKC, lowercase, curly quotes and dashes made plain, emphasis and bracket marks
/// dropped, whitespace collapsed. The same steps run on the value.
fn fold(raw: &[char]) -> Folded {
    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
    let (mut text, mut map, mut ends) = (Vec::new(), Vec::new(), Vec::new());
    let mut space = false;
    let mut index = 0;
    while index < raw.len() {
        let mut next = index + 1;
        while next < raw.len() && is_mark(raw[next]) {
            next += 1;
        }
        let unit: String = raw[index..next].iter().collect();
        let normalized = nfkc.normalize(&unit).into_owned();
        // A character whose NFKC form is much longer (U+FDFA) stays as it is, on both sides.
        let chosen = if utf16_len(&normalized) > 4 * utf16_len(&unit) { unit } else { normalized };
        for character in chosen.chars() {
            let plain = match character {
                '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' | '\u{2032}' => '\'',
                '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' | '\u{2033}' => '"',
                '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
                other => other,
            };
            if matches!(plain, '*' | '_' | '`' | '[' | ']') {
                continue;
            }
            if is_js_space(plain) {
                if !text.is_empty() {
                    space = true;
                }
                continue;
            }
            if space {
                text.push(' ');
                map.push(index);
                ends.push(index);
                space = false;
            }
            for lower in plain.to_lowercase() {
                text.push(lower);
                map.push(index);
                ends.push(next);
            }
        }
        index = next;
    }
    Folded { text, map, ends }
}

/// `WebExtractPage`: the page split into lines, with a lazily folded copy for text matching.
struct Page {
    chars: Vec<char>,
    lines: Vec<String>,
    starts: Vec<usize>,
    folded: std::cell::OnceCell<Folded>,
}

impl Page {
    fn new(text: &str) -> Self {
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let mut starts = Vec::with_capacity(lines.len());
        let mut offset = 0;
        for line in &lines {
            starts.push(offset);
            offset += line.chars().count() + 1;
        }
        Self { chars: text.chars().collect(), lines, starts, folded: std::cell::OnceCell::new() }
    }

    fn folded(&self) -> &Folded {
        self.folded.get_or_init(|| fold(&self.chars))
    }

    /// The line index holding scalar offset `at`.
    fn line_at(&self, at: usize) -> usize {
        self.starts.partition_point(|start| *start <= at).saturating_sub(1)
    }

    /// Every line touched by a text match, with offsets in that full context.
    fn location(&self, start: usize, end: usize) -> Located {
        let first = self.line_at(start);
        let last = self.line_at(end.saturating_sub(1));
        let (first_start, last_end) = (self.starts[first], self.starts[last] + self.lines[last].chars().count());
        Located {
            line: self.chars[first_start..last_end].iter().collect(),
            start: start - first_start,
            end: end - first_start,
        }
    }
}

/// `citeLine`: a flattened window containing all of `[start, end)`, or no citation if it cannot fit.
pub fn cite_line(line: &str, start: usize, end: usize) -> Option<String> {
    let text = flat(line);
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= WEB_EXTRACT_MAX_SOURCE_LINE_CHARS {
        return Some(text);
    }
    let raw: Vec<char> = line.chars().collect();
    let before = |at: usize| -> isize {
        let prefix: String = raw[..at.min(raw.len())].iter().collect();
        collapse_spaces(&prefix).trim_start_matches(is_js_space).chars().count() as isize
    };
    let (first, last, total) = (before(start), before(end), characters.len() as isize);
    let room = WEB_EXTRACT_MAX_SOURCE_LINE_CHARS as isize
        - (last - first)
        - isize::from(first > 0)
        - isize::from(last < total);
    if room < 0 {
        return None;
    }
    let mut before_context = first.min(room / 2);
    let after_context = (total - last).min(room - before_context);
    before_context = first.min(room - after_context);
    let (from, to) = ((first - before_context).max(0) as usize, ((last + after_context).min(total)).max(0) as usize);
    let window: String = characters[from.min(to)..to].iter().collect();
    Some(format!(
        "{}{}{}",
        if from > 0 { "…" } else { "" },
        flat(&window),
        if (to as isize) < total { "…" } else { "" }
    ))
}

fn cited(located: Option<&Located>) -> Option<String> {
    located.and_then(|l| cite_line(&l.line, l.start, l.end))
}

/// `locateText`: anywhere on the page, as whole words where the value starts or ends with one.
fn locate_text(value: &str, page: &Page) -> Option<Located> {
    let wanted = fold(&value.chars().collect::<Vec<_>>()).text;
    if wanted.is_empty() {
        return None;
    }
    let folded = page.folded();
    let text = &folded.text;
    let word_start = is_word(wanted.first().copied());
    let word_end = is_word(wanted.last().copied());
    if text.len() < wanted.len() {
        return None;
    }
    for at in 0..=text.len() - wanted.len() {
        if text[at..at + wanted.len()] != wanted[..] {
            continue;
        }
        if word_start && at > 0 && is_word(Some(text[at - 1])) {
            continue;
        }
        if word_end && is_word(text.get(at + wanted.len()).copied()) {
            continue;
        }
        return Some(page.location(folded.map[at], folded.ends[at + wanted.len() - 1]));
    }
    None
}

/// Thousands separators seen on pages: comma, period, space, no-break and narrow no-break space, apostrophe.
fn is_number_separator(c: Option<char>) -> bool {
    matches!(c, Some(',' | '.' | ' ' | '\u{a0}' | '\u{202f}' | '\''))
}

fn is_digit(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_digit())
}

/// `groupReadings`: "1.299" is 1.299 or 1299, "1.299,00" is 1299.
fn group_readings(groups: &[String], separators: &[char]) -> Vec<f64> {
    if groups.len() == 1 {
        return vec![digits_number(&groups[0])];
    }
    let thousands = |parts: &[String]| parts[1..].iter().all(|part| part.len() == 3);
    let mut readings = Vec::new();
    if thousands(groups) {
        readings.push(digits_number(&groups.concat()));
    }
    let decimal = separators.last().copied();
    if matches!(decimal, Some('.' | ','))
        && separators[..separators.len() - 1].iter().all(|s| Some(*s) != decimal)
        && thousands(&groups[..groups.len() - 1])
    {
        readings.push(
            format!("{}.{}", groups[..groups.len() - 1].concat(), groups[groups.len() - 1]).parse().unwrap_or(f64::NAN),
        );
    }
    readings
}

fn same_number(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-9 * right.abs().max(1.0)
}

fn char_offset(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

/// `locateNumber`: the first line holding the number, sign included: 299 is not in "1 299",
/// -42 is not "42", and "1.2k" is 1200.
fn locate_number(value: f64, page: &Page) -> Option<Located> {
    static SUFFIX: LazyLock<fancy_regex::Regex> =
        LazyLock::new(|| re("(?i)^(?:([kmb]|bn)(?![\\p{L}\\p{N}])|\\s+(thousand|million|billion)\\b)"));
    for line_text in &page.lines {
        let line: Vec<char> = line_text.chars().collect();
        let at = |i: isize| if i < 0 { None } else { line.get(i as usize).copied() };
        let mut index = 0_usize;
        while index < line.len() {
            if !is_digit(at(index as isize)) || is_digit(at(index as isize - 1)) {
                index += 1;
                continue;
            }
            let (mut groups, mut separators, mut starts) = (Vec::new(), Vec::new(), Vec::new());
            let mut end = index;
            loop {
                starts.push(end);
                let from = end;
                while is_digit(line.get(end).copied()) {
                    end += 1;
                }
                groups.push(line[from..end].iter().collect::<String>());
                if !is_number_separator(line.get(end).copied()) || !is_digit(line.get(end + 1).copied()) {
                    break;
                }
                separators.push(line[end]);
                end += 1;
            }
            let rest: String = line[end..].iter().collect();
            let suffix = SUFFIX.captures(&rest).ok().flatten();
            let suffix_len = suffix.as_ref().and_then(|c| c.get(0)).map_or(0, |m| m.as_str().chars().count());
            let multiplier = suffix.as_ref().and_then(|c| c.get(1).or_else(|| c.get(2))).and_then(|m| {
                match m.as_str().to_lowercase().as_str() {
                    "k" | "thousand" => Some(1e3),
                    "m" | "million" => Some(1e6),
                    "b" | "bn" | "billion" => Some(1e9),
                    _ => None,
                }
            });
            // A minus, optionally before a currency sign, that does not join two words or numbers.
            let mut sign = index as isize - 1;
            if matches!(at(sign), Some('$' | '€' | '£' | '¥')) {
                sign -= 1;
            }
            let negative = matches!(at(sign), Some('-' | '−')) && !is_word(at(sign - 1));
            let signed = |reading: f64| if negative { -reading } else { reading };
            let readings = group_readings(&groups, &separators);
            if readings.iter().any(|reading| same_number(signed(reading * multiplier.unwrap_or(1.0)), value)) {
                return Some(Located {
                    line: line_text.clone(),
                    start: if negative { sign as usize } else { index },
                    end: end + suffix_len,
                });
            }
            if readings.is_empty() {
                for (group_index, group) in groups.iter().enumerate() {
                    let reading = digits_number(group);
                    if same_number(if group_index == 0 { signed(reading) } else { reading }, value) {
                        let from = starts[group_index];
                        return Some(Located { line: line_text.clone(), start: from, end: from + group.len() });
                    }
                }
            }
            index = end;
        }
    }
    None
}

fn month_number(name: &str) -> Option<i64> {
    Some(match name.to_lowercase().as_str() {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return None,
    })
}

const MONTH: &str = "(jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|june?|july?|aug(?:ust)?|sept?(?:ember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)";

/// `DATE_PATTERNS`: each reads a match as `[month, day, year]` candidates.
type DateReader = fn(&fancy_regex::Captures<'_, str>) -> Vec<(Option<i64>, i64, Option<i64>)>;

fn capture_number(c: &fancy_regex::Captures<'_, str>, i: usize) -> Option<i64> {
    c.get(i).and_then(|m| m.as_str().parse().ok())
}

static DATE_PATTERNS: LazyLock<Vec<(fancy_regex::Regex, DateReader)>> = LazyLock::new(|| {
    vec![
        (
            re("(?<![0-9])([0-9]{4})[-/.]([0-9]{1,2})[-/.]([0-9]{1,2})(?![0-9])"),
            (|c| vec![(capture_number(c, 2), capture_number(c, 3).unwrap_or(0), capture_number(c, 1))]) as DateReader,
        ),
        (
            re(&format!(
                "(?i)(?<!\\p{{L}}){MONTH}\\.?\\s+([0-9]{{1,2}})(?:st|nd|rd|th)?(?![0-9])(?:,?\\s+([0-9]{{4}})(?![0-9]))?"
            )),
            |c| {
                vec![(
                    c.get(1).and_then(|m| month_number(m.as_str())),
                    capture_number(c, 2).unwrap_or(0),
                    capture_number(c, 3),
                )]
            },
        ),
        (
            re(&format!(
                "(?i)(?<![0-9])([0-9]{{1,2}})(?:st|nd|rd|th)?\\s+(?:of\\s+)?{MONTH}(?!\\p{{L}})\\.?(?:,?\\s+([0-9]{{4}})(?![0-9]))?"
            )),
            |c| {
                vec![(
                    c.get(2).and_then(|m| month_number(m.as_str())),
                    capture_number(c, 1).unwrap_or(0),
                    capture_number(c, 3),
                )]
            },
        ),
        (re("(?<![0-9/.-])([0-9]{1,2})[/.-]([0-9]{1,2})[/.-]([0-9]{4}|[0-9]{2})(?![0-9/.-])"), |c| {
            let year_text = c.get(3).map_or("", |m| m.as_str());
            let year = year_text.parse::<i64>().unwrap_or(0) + if year_text.len() == 2 { 2000 } else { 0 };
            let (a, b) = (capture_number(c, 1).unwrap_or(0), capture_number(c, 2).unwrap_or(0));
            vec![(Some(a), b, Some(year)), (Some(b), a, Some(year))]
        }),
    ]
});

/// `dateInLine`: the wanted day in ISO, English month-name or numeric form; a year-less form
/// matches month and day.
fn date_in_line(wanted: IsoDate, line: &str) -> Option<Located> {
    if !line.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    for (pattern, read) in DATE_PATTERNS.iter() {
        for captures in pattern.captures_iter(line).flatten() {
            let whole = captures.get(0)?;
            if read(&captures).iter().any(|(month, day, year)| {
                *month == Some(wanted.month) && *day == wanted.day && year.is_none_or(|y| y == wanted.year)
            }) {
                return Some(Located {
                    line: line.to_owned(),
                    start: char_offset(line, whole.start()),
                    end: char_offset(line, whole.end()),
                });
            }
        }
    }
    None
}

fn locate_date(value: &str, page: &Page) -> Option<Located> {
    let wanted = iso_date(value)?;
    page.lines.iter().find_map(|line| date_in_line(wanted, line))
}

/// `timeInLine`: 24-hour form, 12-hour form with am/pm, or "noon"/"midnight".
fn time_in_line(hours: f64, minutes: f64, seconds: f64, line: &str) -> Option<Located> {
    static TIME: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        re(
            "(?i)(?<![0-9:])([0-9]{1,2})(?::([0-9]{2}))?(?::([0-9]{2}))?(?:\\s*([ap])\\.?\\s?m\\b\\.?)?(?![0-9:])|\\b(noon|midnight)\\b",
        )
    });
    for captures in TIME.captures_iter(line).flatten() {
        let whole = captures.get(0)?;
        let (hour, minute, second);
        if let Some(word) = captures.get(5) {
            hour = if word.as_str().eq_ignore_ascii_case("noon") { 12.0 } else { 0.0 };
            minute = 0.0;
            second = None;
        } else {
            // A bare number is only a time with minutes or am/pm.
            if captures.get(2).is_none() && captures.get(4).is_none() {
                continue;
            }
            let mut h = captures.get(1).map_or(0.0, |m| digits_number(m.as_str()));
            minute = captures.get(2).map_or(0.0, |m| digits_number(m.as_str()));
            second = captures.get(3).map(|m| digits_number(m.as_str()));
            if let Some(meridiem) = captures.get(4) {
                if !(1.0..=12.0).contains(&h) {
                    continue;
                }
                h = (h % 12.0) + if meridiem.as_str().eq_ignore_ascii_case("p") { 12.0 } else { 0.0 };
            }
            hour = h;
        }
        if hour == hours && minute == minutes && second.unwrap_or(0.0) == seconds {
            return Some(Located {
                line: line.to_owned(),
                start: char_offset(line, whole.start()),
                end: char_offset(line, whole.end()),
            });
        }
    }
    None
}

fn time_parts(value: &str) -> (f64, f64, f64) {
    let parts: Vec<f64> = value.split(':').map(digits_number).collect();
    (
        parts.first().copied().unwrap_or(f64::NAN),
        parts.get(1).copied().unwrap_or(f64::NAN),
        parts.get(2).copied().unwrap_or(0.0),
    )
}

fn locate_time(value: &str, page: &Page) -> Option<Located> {
    let (hours, minutes, seconds) = time_parts(value);
    page.lines.iter().find_map(|line| time_in_line(hours, minutes, seconds, line))
}

/// `zonePattern`: a UTC offset as pages write it.
fn zone_pattern(zone: &str) -> Option<fancy_regex::Regex> {
    let offset = if zone == "Z" { "+00:00" } else { zone };
    let sign = if offset.starts_with('+') { "\\+" } else { "[-−]" };
    let (hours, minutes) = (offset.get(1..3)?, offset.get(4..6)?);
    let numeric = format!("(?<![0-9:]){sign}{hours}:?{minutes}(?![0-9])");
    if hours == "00" && minutes == "00" {
        return fancy_regex::Regex::new(&format!(
            "(?:(?<=[0-9])Z|(?<!\\p{{L}})(?:UTC|GMT))(?!\\p{{L}})(?!\\s?[-+−]\\s?[0-9])|{numeric}"
        ))
        .ok();
    }
    let minutes_part = if minutes == "00" { "(?::?00)?".to_owned() } else { format!(":?{minutes}") };
    let named =
        format!("(?<!\\p{{L}})(?:UTC|GMT)\\s?{sign}\\s?0?{}{minutes_part}(?![:.]?[0-9])", hours.parse::<u32>().ok()?);
    fancy_regex::Regex::new(&format!("(?i){named}|{numeric}")).ok()
}

/// `locateDateTime`: the date, the time and any UTC offset on one line.
fn locate_date_time(value: &str, page: &Page) -> Option<Located> {
    if let Some(exact) = locate_text(value, page) {
        return Some(exact);
    }
    static ISO_DATETIME: LazyLock<regex::Regex> = LazyLock::new(|| {
        plain_re(
            "^([0-9]{4}-[0-9]{2}-[0-9]{2})T([0-9]{2}):([0-9]{2})(?::([0-9]{2}))?(?:\\.([0-9]+))?(Z|[+-][0-9]{2}:[0-9]{2})?$",
        )
    });
    let captures = ISO_DATETIME.captures(value)?;
    let wanted = iso_date(&captures[1])?;
    // Pages do not write fractions of a second; only a zero fraction can match.
    if captures.get(5).is_some_and(|f| f.as_str().bytes().any(|b| (b'1'..=b'9').contains(&b))) {
        return None;
    }
    let number = |i: usize| captures.get(i).map_or(0.0, |m| digits_number(m.as_str()));
    let (hours, minutes, seconds) = (number(2), number(3), number(4));
    let zone = match captures.get(6) {
        Some(zone) => Some(zone_pattern(zone.as_str())?),
        None => None,
    };
    for line in &page.lines {
        let Some(date) = date_in_line(wanted, line) else { continue };
        let Some(time) = time_in_line(hours, minutes, seconds, line) else { continue };
        let offset = match &zone {
            Some(zone) => match zone.find(line).ok().flatten() {
                Some(found) => Some((char_offset(line, found.start()), char_offset(line, found.end()))),
                None => continue,
            },
            None => None,
        };
        return Some(Located {
            line: line.clone(),
            start: date.start.min(time.start).min(offset.map_or(usize::MAX, |o| o.0)),
            end: date.end.max(time.end).max(offset.map_or(0, |o| o.1)),
        });
    }
    None
}

fn duration_alias(text: &str) -> Option<&'static str> {
    Some(match text.to_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => "seconds",
        "min" | "mins" | "minute" | "minutes" => "minutes",
        "h" | "hr" | "hrs" | "hour" | "hours" => "hours",
        "d" | "day" | "days" => "days",
        "w" | "wk" | "wks" | "week" | "weeks" => "weeks",
        "mo" | "mos" | "month" | "months" => "months",
        "y" | "yr" | "yrs" | "year" | "years" => "years",
        _ => return None,
    })
}

/// `convertDuration`: months and years only convert to each other.
fn convert_duration(amount: f64, unit: &str, wanted: &str) -> Option<f64> {
    let seconds_in = |u: &str| match u {
        "seconds" => Some(1.0),
        "minutes" => Some(60.0),
        "hours" => Some(3_600.0),
        "days" => Some(86_400.0),
        "weeks" => Some(604_800.0),
        _ => None,
    };
    let months_in = |u: &str| match u {
        "months" => Some(1.0),
        "years" => Some(12.0),
        _ => None,
    };
    for table in [&seconds_in as &dyn Fn(&str) -> Option<f64>, &months_in] {
        if let (Some(from), Some(to)) = (table(unit), table(wanted)) {
            return Some(amount * from / to);
        }
    }
    None
}

/// `locateDuration`: a written duration equal to the value in the requested unit. Amounts in
/// falling units written together are one duration, so only their total counts.
fn locate_duration(value: f64, unit: &str, page: &Page) -> Option<Located> {
    static DURATION: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        re(
            "(?i)(?<![0-9.,])([0-9]+(?:\\.[0-9]+)?)\\s?-?\\s?(seconds?|secs?|minutes?|mins?|hours?|hrs?|days?|weeks?|wks?|months?|mos?|years?|yrs?|[shdwy])(?![\\p{L}\\p{N}])",
        )
    });
    static JOINER: LazyLock<fancy_regex::Regex> = LazyLock::new(|| re("(?i)^\\s*(?:,|and)?\\s*$"));
    struct Group {
        start: usize,
        end: usize,
        total: Option<f64>,
        smallest: usize,
    }
    for line in &page.lines {
        let mut groups: Vec<Group> = Vec::new();
        for captures in DURATION.captures_iter(line).flatten() {
            let (Some(whole), Some(amount), Some(written)) = (captures.get(0), captures.get(1), captures.get(2)) else {
                continue;
            };
            let Some(written) = duration_alias(written.as_str()) else { continue };
            let rank = DURATION_UNITS.iter().position(|u| *u == written).unwrap_or(0);
            let amount = convert_duration(amount.as_str().parse().unwrap_or(f64::NAN), written, unit);
            let (start, end) = (whole.start(), whole.end());
            match groups.last_mut() {
                Some(previous)
                    if rank < previous.smallest && JOINER.is_match(&line[previous.end..start]).unwrap_or(false) =>
                {
                    previous.end = end;
                    previous.smallest = rank;
                    previous.total = previous.total.zip(amount).map(|(a, b)| a + b);
                }
                _ => groups.push(Group { start, end, total: amount, smallest: rank }),
            }
        }
        for group in &groups {
            if group.total.is_some_and(|total| same_number(total, value)) {
                return Some(Located {
                    line: line.clone(),
                    start: char_offset(line, group.start),
                    end: char_offset(line, group.end),
                });
            }
        }
    }
    None
}

fn locate_item(kind: &str, value: &Value, page: &Page) -> Option<Located> {
    match kind {
        "number" => finite_number(value).and_then(|n| locate_number(n, page)),
        "date" => value.as_str().and_then(|s| locate_date(s, page)),
        _ => value.as_str().and_then(|s| locate_text(s, page)),
    }
}

/// `locateTyped`: where on the page a well-typed value is.
fn locate_typed(spec: &FieldSpec, value: &Value, page: &Page) -> Option<Located> {
    match spec.kind {
        "text" | "number" | "date" => locate_item(spec.kind, value, page),
        "duration" => finite_number(value).and_then(|n| locate_duration(n, spec.unit.unwrap_or("seconds"), page)),
        "time" => value.as_str().and_then(|s| locate_time(s, page)),
        "datetime" => value.as_str().and_then(|s| locate_date_time(s, page)),
        "list" => {
            let items = value.as_array().filter(|items| !items.is_empty())?;
            let mut locations = Vec::new();
            for item in items {
                locations.push(locate_item(spec.items.unwrap_or("text"), item, page)?);
            }
            let first = locations[0].clone();
            if locations.iter().all(|located| located.line == first.line) {
                let start = locations.iter().map(|l| l.start).min().unwrap_or(first.start);
                let end = locations.iter().map(|l| l.end).max().unwrap_or(first.end);
                return Some(Located { line: first.line, start, end });
            }
            // Separate source spans are joined with an explicit omission marker.
            let line = locations
                .iter()
                .map(|l| l.line.chars().skip(l.start).take(l.end - l.start).collect::<String>())
                .collect::<Vec<_>>()
                .join(" … ");
            let end = line.chars().count();
            Some(Located { line, start: 0, end })
        }
        _ => None,
    }
}

/// `WebExtractFieldResult`.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldResult {
    /// Typed, confident, and found on the page at `source_line`.
    Extracted {
        /// The value.
        value: Value,
        /// The model's confidence.
        confidence: f64,
        /// The page line it came from.
        source_line: String,
    },
    /// A guess only.
    Uncertain {
        /// The guess.
        guess: Value,
        /// The model's confidence, when valid.
        confidence: Option<f64>,
        /// The page line, when found.
        source_line: Option<String>,
        /// Not found anywhere on the page.
        not_found: bool,
    },
    /// The model found no value.
    Null,
}

impl FieldResult {
    fn status(&self) -> &'static str {
        match self {
            Self::Extracted { .. } => "extracted",
            Self::Uncertain { .. } => "uncertain",
            Self::Null => "null",
        }
    }

    /// The structured form scripts receive.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Extracted { value, confidence, source_line } => json!({
                "status": "extracted", "value": value.clone(), "confidence": *confidence, "sourceLine": source_line.as_str(),
            }),
            Self::Uncertain { guess, confidence, source_line, not_found } => {
                let mut out = Object::new();
                out.insert("status", Value::from("uncertain"));
                out.insert("guess", guess.clone());
                if let Some(confidence) = confidence {
                    out.insert("confidence", Value::from(*confidence));
                }
                if let Some(source_line) = source_line {
                    out.insert("sourceLine", Value::from(source_line.as_str()));
                }
                if *not_found {
                    out.insert("notFound", Value::Bool(true));
                }
                Value::Object(out)
            }
            Self::Null => json!({"status": "null", "value": null}),
        }
    }
}

/// `String(value)` for a string or number.
fn js_string_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.as_str().to_owned()),
        Value::Number(n) => Some(aiden_json::js_number_to_string(*n)),
        _ => None,
    }
}

/// `checkedAgainstPage`: an extracted value must be on the page; one that is not becomes an
/// uncertain guess marked `notFound`.
fn checked_against_page(spec: &FieldSpec, verdict: Verdict, page: &Page) -> FieldResult {
    let (value, confidence, extracted) = match verdict {
        Verdict::Null => return FieldResult::Null,
        Verdict::Extracted { value, confidence } => (value, Some(confidence), true),
        Verdict::Uncertain { guess, confidence } => (guess, confidence, false),
    };
    let located = if spec_matches(spec, &value) {
        locate_typed(spec, &value, page)
    } else {
        // A guess of the wrong type may still be on the page as written ("Oct 27").
        js_string_of(&value).and_then(|text| locate_text(&text, page))
    };
    let source_line = cited(located.as_ref());
    if extracted && let (Some(source_line), Some(confidence)) = (&source_line, confidence) {
        return FieldResult::Extracted { value, confidence, source_line: source_line.clone() };
    }
    FieldResult::Uncertain {
        guess: value,
        confidence,
        not_found: source_line.is_none() && located.is_none(),
        source_line,
    }
}

/// `WebPageExtraction`.
#[derive(Debug, Clone, PartialEq)]
pub enum PageExtraction {
    /// The checked fields, in request order.
    Fields {
        /// Per field.
        fields: Vec<(String, FieldResult)>,
        /// Only the first part of the page was read.
        cut: bool,
    },
    /// Extraction failed; the page may still be returned.
    Error(ExtractErrorKind),
}

/// The caller cancelled extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractCancelled;

/// `extractWebPageFields`: model failures become [`PageExtraction::Error`] so the caller can
/// still return the page; a caller cancellation is `Err`.
pub fn extract_web_page_fields(
    page: &str,
    fields: &[(String, FieldSpec)],
    model: &dyn ExtractModel,
    reference_date: &str,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<PageExtraction, ExtractCancelled> {
    let state = slice_utf16(page, model.max_page_chars());
    let mut specs = Object::new();
    for (name, spec) in fields {
        specs.insert(name.as_str(), spec.to_value());
    }
    let response = match model.run(&ExtractModelRequest { page: &state, fields: &specs, reference_date, cancelled }) {
        Ok(response) => response,
        Err(ExtractModelError::Cancelled) => return Err(ExtractCancelled),
        Err(ExtractModelError::Kind(kind)) => {
            return if cancelled() { Err(ExtractCancelled) } else { Ok(PageExtraction::Error(kind)) };
        }
    };
    if cancelled() {
        return Err(ExtractCancelled);
    }
    let Some(answers) = response.answers.as_object() else {
        return Ok(PageExtraction::Error(ExtractErrorKind::InvalidResponse));
    };
    let checked_page = Page::new(&state);
    let mut results = Vec::new();
    for (name, spec) in fields {
        match verdict_for(spec, answers.get(name)) {
            Ok(verdict) => results.push((name.clone(), checked_against_page(spec, verdict, &checked_page))),
            Err(kind) => return Ok(PageExtraction::Error(kind)),
        }
    }
    Ok(PageExtraction::Fields { fields: results, cut: utf16_len(&state) < utf16_len(page) || response.truncated })
}

// ── Text the model reads ─────────────────────────────────────────────────

fn shown(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.as_str().to_owned(),
        other => aiden_json::to_string(other),
    };
    let length = utf16_len(&text);
    if length > MAX_SHOWN_VALUE_CHARS {
        format!("{}… [{length} characters]", slice_utf16(&text, MAX_SHOWN_VALUE_CHARS))
    } else {
        text
    }
}

/// `formatWebPageExtraction`: one line per field, as the model sees it.
pub fn format_web_page_extraction(extraction: &PageExtraction) -> String {
    let (fields, cut) = match extraction {
        PageExtraction::Error(kind) => return format!("Extraction failed: {}.", kind.message()),
        PageExtraction::Fields { fields, cut } => (fields, *cut),
    };
    let mut lines: Vec<String> = fields
        .iter()
        .map(|(name, result)| match result {
            FieldResult::Null => format!("{name}: not on the page"),
            FieldResult::Extracted { value, confidence, source_line } => {
                format!("{name}: {} ({}) from \"{source_line}\"", shown(value), aiden_json::js_to_fixed(*confidence, 2))
            }
            FieldResult::Uncertain { guess, confidence, source_line, not_found } => format!(
                "{name}: uncertain (guess {}{}{}){}",
                shown(guess),
                confidence.map_or(String::new(), |c| format!(", {}", aiden_json::js_to_fixed(c, 2))),
                if *not_found { "; not found on the page" } else { "" },
                source_line.as_ref().map_or(String::new(), |line| format!(" from \"{line}\""))
            ),
        })
        .collect();
    if cut {
        lines.push("(Only the first part of the page was read.)".to_owned());
    }
    if fields.iter().any(|(_, result)| matches!(result, FieldResult::Uncertain { .. })) {
        lines.push(
            "Uncertain values are guesses, not read from the page; check them before relying on them.".to_owned(),
        );
    }
    lines.join("\n")
}

/// The structured `fields` map scripts receive.
pub fn fields_value(fields: &[(String, FieldResult)]) -> Value {
    let mut out = Object::new();
    for (name, result) in fields {
        out.insert(name.as_str(), result.to_value());
    }
    Value::Object(out)
}

// ── Recap (renderer/shared/web-extract.ts) ───────────────────────────────

/// `oneLine`: C0 controls (newline and tab included) and DEL never reach a one-line display.
fn one_line(value: &str) -> String {
    let controls: String = value.chars().map(|c| if (c as u32) <= 0x1f || c == '\u{7f}' { ' ' } else { c }).collect();
    flat(&controls)
}

fn clip(value: &str, maximum: usize) -> String {
    let characters: Vec<char> = value.chars().collect();
    if characters.len() <= maximum {
        value.to_owned()
    } else {
        format!("{}…", characters[..maximum - 1].iter().collect::<String>())
    }
}

/// `displayWebExtractValue`: text as is, anything else as JSON.
pub fn display_web_extract_value(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.as_str().to_owned(),
        other => aiden_json::to_string(other),
    };
    clip(&one_line(&text), WEB_EXTRACT_MAX_RECAP_VALUE_CHARS)
}

fn bounded_string(value: Option<&Value>, maximum: usize) -> Option<String> {
    let value = value?.as_str()?;
    let line = one_line(value);
    (!line.is_empty() && line == value && line.chars().count() <= maximum).then_some(line)
}

fn confidence_of(value: Option<&Value>) -> Option<f64> {
    value.and_then(finite_number).filter(|c| (0.0..=1.0).contains(c))
}

/// `buildWebExtractRecap`: the transcript recap for one page, or `None` when it would not pass
/// [`parse_web_extract_recap`].
pub fn build_web_extract_recap(
    url: &str,
    cut: bool,
    error: Option<ExtractErrorKind>,
    fields: &[(String, FieldResult)],
) -> Option<Value> {
    let host = url::Url::parse(url).ok()?.host_str()?.to_owned();
    let fields: Vec<Value> = fields
        .iter()
        .map(|(name, result)| {
            let mut out = Object::new();
            out.insert("name", Value::from(name.as_str()));
            out.insert("status", Value::from(result.status()));
            let (value, confidence, source_line, not_found) = match result {
                FieldResult::Null => return Value::Object(out),
                FieldResult::Extracted { value, confidence, source_line } => {
                    (value, Some(*confidence), Some(source_line), false)
                }
                FieldResult::Uncertain { guess, confidence, source_line, not_found } => {
                    (guess, *confidence, source_line.as_ref(), *not_found)
                }
            };
            let display = display_web_extract_value(value);
            if !display.is_empty() {
                out.insert("value", Value::from(display));
            }
            if let Some(confidence) = confidence {
                out.insert("confidence", Value::from(confidence));
            }
            let source_line = source_line.map(|line| clip(&one_line(line), WEB_EXTRACT_MAX_SOURCE_LINE_CHARS));
            if let Some(line) = source_line.filter(|line| !line.is_empty()) {
                out.insert("sourceLine", Value::from(line));
            }
            if not_found {
                out.insert("notFound", Value::Bool(true));
            }
            Value::Object(out)
        })
        .collect();
    let mut recap = Object::new();
    recap.insert("version", Value::from(WEB_EXTRACT_RECAP_VERSION));
    recap.insert("host", Value::from(host));
    recap.insert("cut", Value::Bool(cut));
    if let Some(error) = error {
        recap.insert("error", Value::from(error.as_str()));
    }
    recap.insert("fields", Value::Array(fields));
    parse_web_extract_recap(&Value::Object(recap))
}

/// `parseWebExtractRecap`: validates a stored or received recap before it reaches the transcript.
pub fn parse_web_extract_recap(value: &Value) -> Option<Value> {
    let input = value.as_object()?;
    if input.get("version").and_then(Value::as_f64) != Some(WEB_EXTRACT_RECAP_VERSION) {
        return None;
    }
    let cut = input.get("cut").and_then(Value::as_bool)?;
    let host = bounded_string(input.get("host"), WEB_EXTRACT_MAX_RECAP_HOST_CHARS)?;
    let candidates = input.get("fields").and_then(Value::as_array).filter(|f| f.len() <= WEB_EXTRACT_MAX_FIELDS)?;
    let error = match input.get("error") {
        None => None,
        Some(error) => Some(ExtractErrorKind::parse(error.as_str()?)?),
    };
    // A failed page has no fields; a page that worked has at least one.
    if error.is_none() == candidates.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = Vec::new();
    let mut fields = Vec::new();
    for candidate in candidates {
        let field = candidate.as_object()?;
        let name = field.get("name").and_then(Value::as_str)?;
        if !is_web_extract_field_name(name) || names.contains(&name) {
            return None;
        }
        names.push(name);
        let status = field.get("status").and_then(Value::as_str)?;
        if !matches!(status, "extracted" | "uncertain" | "null") {
            return None;
        }
        let mut out = Object::new();
        out.insert("name", Value::from(name));
        out.insert("status", Value::from(status));
        if status == "null" {
            if ["value", "confidence", "sourceLine", "notFound"].iter().any(|key| field.get(key).is_some()) {
                return None;
            }
            fields.push(Value::Object(out));
            continue;
        }
        let display = bounded_string(field.get("value"), WEB_EXTRACT_MAX_RECAP_VALUE_CHARS);
        if field.get("value").is_some() && display.is_none() {
            return None;
        }
        let confidence = confidence_of(field.get("confidence"));
        if field.get("confidence").is_some() && confidence.is_none() {
            return None;
        }
        let source_line = bounded_string(field.get("sourceLine"), WEB_EXTRACT_MAX_SOURCE_LINE_CHARS);
        if field.get("sourceLine").is_some() && source_line.is_none() {
            return None;
        }
        let not_found = field.get("notFound");
        if not_found.is_some() && (not_found != Some(&Value::Bool(true)) || status != "uncertain") {
            return None;
        }
        // Extracted means typed, confident and on the page: all three are present.
        if status == "extracted" && (display.is_none() || confidence.is_none() || source_line.is_none()) {
            return None;
        }
        if let Some(display) = display {
            out.insert("value", Value::from(display));
        }
        if let Some(confidence) = confidence {
            out.insert("confidence", Value::from(confidence));
        }
        if let Some(source_line) = source_line {
            out.insert("sourceLine", Value::from(source_line));
        }
        if not_found.is_some() {
            out.insert("notFound", Value::Bool(true));
        }
        fields.push(Value::Object(out));
    }
    let mut recap = Object::new();
    recap.insert("version", Value::from(WEB_EXTRACT_RECAP_VERSION));
    recap.insert("host", Value::from(host));
    recap.insert("cut", Value::Bool(cut));
    if let Some(error) = error {
        recap.insert("error", Value::from(error.as_str()));
    }
    recap.insert("fields", Value::Array(fields));
    Some(Value::Object(recap))
}
