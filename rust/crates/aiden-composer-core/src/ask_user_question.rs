//! `renderer/shared/ask-user-question.ts`: the agent's questionnaire contract (prompt,
//! answers, transcript recap) and the copy built from it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use aiden_json::{Object, Value, json};
use aiden_shared::js::{is_safe_integer, trim};
use regex::Regex;

/// Wire version.
pub const ASK_USER_QUESTION_VERSION: u32 = 1;
/// The agent tool's name.
pub const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";
/// At most this many questions.
pub const ASK_USER_MAX_QUESTIONS: usize = 4;
/// At least this many options per question.
pub const ASK_USER_MIN_OPTIONS: usize = 2;
/// At most this many options per question.
pub const ASK_USER_MAX_OPTIONS: usize = 5;
/// Header length in code points.
pub const ASK_USER_MAX_HEADER_LENGTH: usize = 16;
/// Option label length in code points.
pub const ASK_USER_MAX_LABEL_LENGTH: usize = 60;
/// Question length in code points.
pub const ASK_USER_MAX_QUESTION_LENGTH: usize = 1_000;
/// Option description length in code points.
pub const ASK_USER_MAX_DESCRIPTION_LENGTH: usize = 2_000;
/// Custom answer length in code points.
pub const ASK_USER_MAX_CUSTOM_ANSWER_LENGTH: usize = 4_000;
/// Shortest wait the agent may request.
pub const ASK_USER_MIN_TIMEOUT_SECONDS: f64 = 30.0;
/// Longest wait the agent may request.
pub const ASK_USER_MAX_TIMEOUT_SECONDS: f64 = 3_600.0;
/// Unattended owners (a paired phone) always carry this deadline.
pub const ASK_USER_UNATTENDED_TIMEOUT_SECONDS: f64 = 300.0;
/// Longest custom answer a transcript recap keeps.
pub const ASK_USER_RECAP_MAX_CUSTOM_LENGTH: usize = 1_000;
const RESERVED_OPTION_LABELS: [&str; 3] = ["Other", "Type something.", "Next"];

/// `AskUserQuestionOptionV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserQuestionOption {
    /// The label (also the answer's wire identity).
    pub label: String,
    /// What choosing it means.
    pub description: String,
}

/// `AskUserQuestionV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserQuestion {
    /// The question.
    pub question: String,
    /// Short chip text.
    pub header: String,
    /// Several options may be chosen.
    pub multi_select: bool,
    /// The choices.
    pub options: Vec<AskUserQuestionOption>,
}

/// `AskUserQuestionPromptV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserQuestionPrompt {
    /// `q-` id.
    pub prompt_id: String,
    /// `s-` stream id.
    pub stream_id: String,
    /// The tool call.
    pub tool_call_id: String,
    /// The questions.
    pub questions: Vec<AskUserQuestion>,
    /// RFC 3339 instant after which the agent continues without an answer.
    pub expires_at: Option<String>,
}

/// `AskUserQuestionAnswerV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskUserQuestionAnswer {
    /// One advertised option.
    Option {
        /// Question index.
        question_index: usize,
        /// The option label.
        answer: String,
    },
    /// Free text.
    Custom {
        /// Question index.
        question_index: usize,
        /// The text.
        answer: String,
    },
    /// Several advertised options.
    Multi {
        /// Question index.
        question_index: usize,
        /// The option labels.
        selected: Vec<String>,
    },
}

impl AskUserQuestionAnswer {
    /// The question it answers.
    pub fn question_index(&self) -> usize {
        match self {
            Self::Option { question_index, .. }
            | Self::Custom { question_index, .. }
            | Self::Multi { question_index, .. } => *question_index,
        }
    }

    /// Wire JSON.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Option { question_index, answer } => {
                json!({"questionIndex": *question_index as f64, "kind": "option", "answer": answer.as_str()})
            }
            Self::Custom { question_index, answer } => {
                json!({"questionIndex": *question_index as f64, "kind": "custom", "answer": answer.as_str()})
            }
            Self::Multi { question_index, selected } => {
                let selected: Vec<Value> = selected.iter().map(|label| Value::from(label.as_str())).collect();
                json!({"questionIndex": *question_index as f64, "kind": "multi", "selected": Value::Array(selected)})
            }
        }
    }
}

/// `AskUserQuestionResponseV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserQuestionResponse {
    /// The prompt answered.
    pub prompt_id: String,
    /// The owner closed the card.
    pub cancelled: bool,
    /// Answers given.
    pub answers: Vec<AskUserQuestionAnswer>,
    /// Main-owned only: the deadline passed. The parser never sets it.
    pub timed_out: bool,
}

/// Clamp an agent-requested wait into the supported window; `None` lets the owner default
/// apply.
pub fn normalize_ask_user_timeout_seconds(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    if !n.is_finite() {
        return None;
    }
    Some(aiden_json::js_round(n).clamp(ASK_USER_MIN_TIMEOUT_SECONDS, ASK_USER_MAX_TIMEOUT_SECONDS))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

static ISO_INSTANT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})\.(\d{3})Z$").ok());

/// Epoch milliseconds of a `Date#toISOString` instant (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn parse_iso_instant(value: &str) -> Option<f64> {
    let captures = ISO_INSTANT.as_ref()?.captures(value)?;
    let field = |index: usize| captures.get(index).and_then(|m| m.as_str().parse::<i64>().ok());
    let (year, month, day) = (field(1)?, field(2)?, field(3)?);
    let (hour, minute, second, ms) = (field(4)?, field(5)?, field(6)?, field(7)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 24 || minute > 59 || second > 59 {
        return None;
    }
    if hour == 24 && (minute != 0 || second != 0 || ms != 0) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) as f64 * 1_000.0 + ms as f64)
}

/// `new Date(ms).toISOString()` for years 0000-9999.
pub fn format_iso_instant(ms: f64) -> Option<String> {
    if !ms.is_finite() {
        return None;
    }
    let ms = ms as i64;
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    if !(0..=9_999).contains(&year) {
        return None;
    }
    let (hour, minute) = (rest / 3_600_000, rest / 60_000 % 60);
    let (second, millis) = (rest / 1_000 % 60, rest % 1_000);
    Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"))
}

/// Milliseconds until the agent stops waiting (0 once expired), or `None` for a prompt that
/// waits for its owner.
pub fn ask_user_question_ms_until_expiry(expires_at: Option<&str>, now: f64) -> Option<f64> {
    let deadline = parse_iso_instant(expires_at.filter(|value| !value.is_empty())?)?;
    Some((deadline - now).max(0.0))
}

/// Keep an already-expired prompt so its owner can turn a late answer into a follow-up.
pub fn retain_expired_ask_user_question_for_late_answer(
    prompt: Option<&AskUserQuestionPrompt>,
    now: f64,
) -> Option<&AskUserQuestionPrompt> {
    prompt.filter(|prompt| ask_user_question_ms_until_expiry(prompt.expires_at.as_deref(), now) == Some(0.0))
}

fn parse_instant(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    if text.encode_utf16().count() > 64 {
        return None;
    }
    let normalized = format_iso_instant(parse_iso_instant(text)?)?;
    (normalized == text).then_some(normalized)
}

static RECOMMENDED_LABEL_SUFFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\s*\(recommended\)$").ok());

/// A label split into its shown text and whether it carries the "(Recommended)" marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecommendedLabel {
    /// The text before the marker (or the whole label).
    pub text: String,
    /// The label ended with the marker.
    pub recommended: bool,
}

/// `parseRecommendedOptionLabel`.
pub fn parse_recommended_option_label(label: &str) -> RecommendedLabel {
    let text = match RECOMMENDED_LABEL_SUFFIX.as_ref() {
        Some(pattern) => pattern.replace(label, "").into_owned(),
        None => label.to_owned(),
    };
    if !text.is_empty() && text != label {
        RecommendedLabel { text, recommended: true }
    } else {
        RecommendedLabel { text: label.to_owned(), recommended: false }
    }
}

/// An option label as the person reads it.
pub fn ask_user_option_display_label(label: &str) -> String {
    parse_recommended_option_label(label).text
}

/// The starting answer for a question whose options carry the recommended marker.
pub fn recommended_ask_user_answer(question: &AskUserQuestion, question_index: usize) -> Option<AskUserQuestionAnswer> {
    let marked: Vec<String> = question
        .options
        .iter()
        .map(|option| option.label.clone())
        .filter(|label| parse_recommended_option_label(label).recommended)
        .collect();
    let first = marked.first()?.clone();
    Some(if question.multi_select {
        AskUserQuestionAnswer::Multi { question_index, selected: marked }
    } else {
        AskUserQuestionAnswer::Option { question_index, answer: first }
    })
}

/// Starting answers for a whole questionnaire, keyed by question index.
pub fn recommended_ask_user_answers(questions: &[AskUserQuestion]) -> BTreeMap<usize, AskUserQuestionAnswer> {
    questions
        .iter()
        .enumerate()
        .filter_map(|(index, question)| recommended_ask_user_answer(question, index).map(|answer| (index, answer)))
        .collect()
}

fn by_index(answers: &[AskUserQuestionAnswer]) -> BTreeMap<usize, &AskUserQuestionAnswer> {
    // Later answers for the same index win, as with `new Map(entries)`.
    answers.iter().map(|answer| (answer.question_index(), answer)).collect()
}

/// Plain-text rendering of an owner's answers, labels kept as the agent wrote them.
pub fn format_ask_user_question_answers(questions: &[AskUserQuestion], answers: &[AskUserQuestionAnswer]) -> String {
    format_ask_user_question_answers_with(questions, answers, str::to_owned)
}

/// [`format_ask_user_question_answers`] with a label rewrite.
pub fn format_ask_user_question_answers_with(
    questions: &[AskUserQuestion],
    answers: &[AskUserQuestionAnswer],
    label: impl Fn(&str) -> String,
) -> String {
    let answers = by_index(answers);
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let shown = match answers.get(&index) {
                None => "Skipped".to_owned(),
                Some(AskUserQuestionAnswer::Multi { selected, .. }) => {
                    selected.iter().map(|item| label(item)).collect::<Vec<_>>().join(", ")
                }
                Some(AskUserQuestionAnswer::Option { answer, .. }) => label(answer),
                Some(AskUserQuestionAnswer::Custom { answer, .. }) => answer.clone(),
            };
            format!("{}. {}\nAnswer: {shown}", index + 1, question.question)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What the person chose, as they would say it (shown as their reply in Bot chats).
pub fn summarize_ask_user_question_response(
    questions: &[AskUserQuestion],
    cancelled: bool,
    answers: &[AskUserQuestionAnswer],
) -> String {
    if cancelled {
        return "Skipped".into();
    }
    let answers = by_index(answers);
    let answer_text = |index: usize| match answers.get(&index) {
        None => "Skipped".to_owned(),
        Some(AskUserQuestionAnswer::Multi { selected, .. }) => {
            selected.iter().map(|label| ask_user_option_display_label(label)).collect::<Vec<_>>().join(", ")
        }
        Some(AskUserQuestionAnswer::Option { answer, .. }) => ask_user_option_display_label(answer),
        Some(AskUserQuestionAnswer::Custom { answer, .. }) => answer.clone(),
    };
    if questions.len() == 1 {
        return answer_text(0);
    }
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| format!("{}: {}", question.header, answer_text(index)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Follow-up message for answers that arrived after the agent stopped waiting.
pub fn format_late_ask_user_question_follow_up(
    questions: &[AskUserQuestion],
    answers: &[AskUserQuestionAnswer],
) -> Option<String> {
    if answers.is_empty() {
        return None;
    }
    Some(format!(
        "Answering your earlier question, which expired before I replied:\n\n{}",
        format_ask_user_question_answers_with(questions, answers, ask_user_option_display_label)
    ))
}

fn bounded_string(value: Option<&Value>, maximum: usize) -> Option<String> {
    let normalized = trim(value?.as_str()?);
    if normalized.is_empty() || normalized.chars().count() > maximum {
        return None;
    }
    Some(normalized.to_owned())
}

static SAFE_IDENTIFIER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^[a-z0-9._:-]+$").ok());

fn safe_identifier(value: Option<&Value>, prefix: Option<&str>) -> Option<String> {
    let text = value?.as_str()?;
    let ok = prefix.is_none_or(|prefix| text.starts_with(prefix))
        && text.encode_utf16().count() <= 128
        && SAFE_IDENTIFIER.as_ref().is_some_and(|pattern| pattern.is_match(text));
    ok.then(|| text.to_owned())
}

/// `parseAskUserQuestions`.
pub fn parse_ask_user_questions(value: &Value) -> Option<Vec<AskUserQuestion>> {
    let items = value.as_array()?;
    if items.is_empty() || items.len() > ASK_USER_MAX_QUESTIONS {
        return None;
    }
    let mut questions = Vec::with_capacity(items.len());
    let mut seen_questions = BTreeSet::new();
    for candidate in items {
        let input = candidate.as_object()?;
        let question = bounded_string(input.get("question"), ASK_USER_MAX_QUESTION_LENGTH)?;
        let header = bounded_string(input.get("header"), ASK_USER_MAX_HEADER_LENGTH)?;
        if seen_questions.contains(&question) {
            return None;
        }
        let raw_options = input.get("options")?.as_array()?;
        if raw_options.len() < ASK_USER_MIN_OPTIONS || raw_options.len() > ASK_USER_MAX_OPTIONS {
            return None;
        }
        // Labels compare as the person reads them, without the marker.
        let mut labels = BTreeSet::new();
        let mut options = Vec::with_capacity(raw_options.len());
        for raw in raw_options {
            let option = raw.as_object()?;
            let label = bounded_string(option.get("label"), ASK_USER_MAX_LABEL_LENGTH)?;
            let description = bounded_string(option.get("description"), ASK_USER_MAX_DESCRIPTION_LENGTH)?;
            let shown = ask_user_option_display_label(&label);
            if shown.is_empty() || RESERVED_OPTION_LABELS.contains(&shown.as_str()) || !labels.insert(shown) {
                return None;
            }
            options.push(AskUserQuestionOption { label, description });
        }
        seen_questions.insert(question.clone());
        questions.push(AskUserQuestion {
            question,
            header,
            multi_select: input.get("multiSelect").and_then(Value::as_bool) == Some(true),
            options,
        });
    }
    Some(questions)
}

fn version_ok(input: &Object) -> bool {
    input.get("version").and_then(Value::as_f64) == Some(f64::from(ASK_USER_QUESTION_VERSION))
}

/// `parseAskUserQuestionPrompt`: only owner-routed envelopes.
pub fn parse_ask_user_question_prompt(value: &Value) -> Option<AskUserQuestionPrompt> {
    let input = value.as_object()?;
    if !version_ok(input) {
        return None;
    }
    let prompt_id = safe_identifier(input.get("promptId"), Some("q-"))?;
    let stream_id = safe_identifier(input.get("streamId"), Some("s-"))?;
    let tool_call_id = safe_identifier(input.get("toolCallId"), None)?;
    let questions = parse_ask_user_questions(input.get("questions")?)?;
    let expires_at = match input.get("expiresAt") {
        None => None,
        Some(value) => Some(parse_instant(value)?),
    };
    Some(AskUserQuestionPrompt { prompt_id, stream_id, tool_call_id, questions, expires_at })
}

fn parse_answer(
    candidate: &Value,
    prompt: &AskUserQuestionPrompt,
    seen: &mut BTreeSet<usize>,
) -> Option<AskUserQuestionAnswer> {
    let answer = candidate.as_object()?;
    let index = answer.get("questionIndex")?.as_f64()?;
    if !is_safe_integer(index) || index < 0.0 {
        return None;
    }
    let question_index = index as usize;
    let question = prompt.questions.get(question_index)?;
    if !seen.insert(question_index) {
        return None;
    }
    let advertised = |label: &str| question.options.iter().any(|option| option.label == label);
    match answer.get("kind").and_then(Value::as_str) {
        Some("option") if !question.multi_select => {
            let selected = bounded_string(answer.get("answer"), ASK_USER_MAX_LABEL_LENGTH)?;
            advertised(&selected).then_some(AskUserQuestionAnswer::Option { question_index, answer: selected })
        }
        Some("custom") => {
            let custom = bounded_string(answer.get("answer"), ASK_USER_MAX_CUSTOM_ANSWER_LENGTH)?;
            Some(AskUserQuestionAnswer::Custom { question_index, answer: custom })
        }
        Some("multi") if question.multi_select => {
            let raw = answer.get("selected")?.as_array()?;
            let selected: Vec<String> =
                raw.iter().filter_map(Value::as_str).filter(|label| advertised(label)).map(str::to_owned).collect();
            if selected.is_empty() || selected.len() != raw.len() {
                return None;
            }
            if selected.iter().collect::<BTreeSet<_>>().len() != selected.len() {
                return None;
            }
            Some(AskUserQuestionAnswer::Multi { question_index, selected })
        }
        _ => None,
    }
}

/// `parseAskUserQuestionResponse`: only advertised answers for `prompt`. A `timedOut` flag is
/// never copied, so a renderer or Remote client cannot forge one.
pub fn parse_ask_user_question_response(
    value: &Value,
    prompt: &AskUserQuestionPrompt,
) -> Option<AskUserQuestionResponse> {
    let input = value.as_object()?;
    if !version_ok(input) || input.get("promptId").and_then(Value::as_str) != Some(prompt.prompt_id.as_str()) {
        return None;
    }
    let cancelled = input.get("cancelled")?.as_bool()?;
    let raw_answers = input.get("answers")?.as_array()?;
    if raw_answers.len() > prompt.questions.len() {
        return None;
    }
    let mut seen = BTreeSet::new();
    let answers =
        raw_answers.iter().map(|candidate| parse_answer(candidate, prompt, &mut seen)).collect::<Option<Vec<_>>>()?;
    Some(AskUserQuestionResponse { prompt_id: prompt.prompt_id.clone(), cancelled, answers, timed_out: false })
}

/// What became of one question in the recap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskUserRecapKind {
    /// One option.
    Option,
    /// Several options.
    Multi,
    /// Free text.
    Custom,
    /// Not answered.
    Skipped,
}

impl AskUserRecapKind {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Option => "option",
            Self::Multi => "multi",
            Self::Custom => "custom",
            Self::Skipped => "skipped",
        }
    }
}

/// How the questionnaire settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskUserRecapOutcome {
    /// The owner answered.
    Answered,
    /// The owner closed the card.
    Dismissed,
    /// The agent stopped waiting.
    Expired,
}

impl AskUserRecapOutcome {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Dismissed => "dismissed",
            Self::Expired => "expired",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "answered" => Some(Self::Answered),
            "dismissed" => Some(Self::Dismissed),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }
}

/// `AskUserQuestionRecapItemV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserRecapItem {
    /// The question.
    pub question: String,
    /// Its header.
    pub header: String,
    /// What became of it.
    pub kind: AskUserRecapKind,
    /// Shown answers.
    pub answers: Vec<String>,
}

/// `AskUserQuestionRecapV1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserQuestionRecap {
    /// How it settled.
    pub outcome: AskUserRecapOutcome,
    /// One per question.
    pub items: Vec<AskUserRecapItem>,
}

impl AskUserQuestionRecap {
    /// Wire JSON.
    pub fn to_value(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|item| {
                let answers: Vec<Value> = item.answers.iter().map(|answer| Value::from(answer.as_str())).collect();
                json!({
                    "question": item.question.as_str(),
                    "header": item.header.as_str(),
                    "kind": item.kind.as_str(),
                    "answers": Value::Array(answers),
                })
            })
            .collect();
        json!({
            "version": f64::from(ASK_USER_QUESTION_VERSION),
            "outcome": self.outcome.as_str(),
            "items": Value::Array(items),
        })
    }
}

fn clip_recap_text(value: &str, maximum: usize) -> String {
    if value.chars().count() <= maximum {
        return value.to_owned();
    }
    let mut clipped: String = value.chars().take(maximum.saturating_sub(1)).collect();
    clipped.push('\u{2026}');
    clipped
}

/// C0 controls other than tab and newline, plus DEL.
fn is_unsafe_control(character: char) -> bool {
    let code = u32::from(character);
    (code < 32 && code != 9 && code != 10) || code == 127
}

fn strip_unsafe_controls(value: &str) -> String {
    value.chars().map(|c| if is_unsafe_control(c) { ' ' } else { c }).collect()
}

/// `buildAskUserQuestionRecap`: the transcript recap of a main-owned response. `None` when the
/// result would not pass [`parse_ask_user_question_recap`].
pub fn build_ask_user_question_recap(
    questions: &[AskUserQuestion],
    cancelled: bool,
    timed_out: bool,
    answers: &[AskUserQuestionAnswer],
) -> Option<AskUserQuestionRecap> {
    let outcome = if timed_out {
        AskUserRecapOutcome::Expired
    } else if cancelled {
        AskUserRecapOutcome::Dismissed
    } else {
        AskUserRecapOutcome::Answered
    };
    let answers = if outcome == AskUserRecapOutcome::Answered { by_index(answers) } else { BTreeMap::new() };
    let items = questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let (kind, shown) = match answers.get(&index) {
                None => (AskUserRecapKind::Skipped, Vec::new()),
                Some(AskUserQuestionAnswer::Multi { selected, .. }) => (
                    AskUserRecapKind::Multi,
                    selected.iter().map(|label| ask_user_option_display_label(label)).collect(),
                ),
                Some(AskUserQuestionAnswer::Custom { answer, .. }) => (
                    AskUserRecapKind::Custom,
                    vec![clip_recap_text(&strip_unsafe_controls(answer), ASK_USER_RECAP_MAX_CUSTOM_LENGTH)],
                ),
                Some(AskUserQuestionAnswer::Option { answer, .. }) => {
                    (AskUserRecapKind::Option, vec![ask_user_option_display_label(answer)])
                }
            };
            AskUserRecapItem {
                question: strip_unsafe_controls(&question.question),
                header: strip_unsafe_controls(&question.header),
                kind,
                answers: shown,
            }
        })
        .collect();
    parse_ask_user_question_recap(&AskUserQuestionRecap { outcome, items }.to_value())
}

fn recap_string(value: Option<&Value>, maximum: usize) -> Option<&str> {
    let text = value?.as_str()?;
    let ok = !trim(text).is_empty() && text.chars().count() <= maximum && !text.chars().any(is_unsafe_control);
    ok.then_some(text)
}

/// `parseAskUserQuestionRecap`: validate a stored or received recap.
pub fn parse_ask_user_question_recap(value: &Value) -> Option<AskUserQuestionRecap> {
    let input = value.as_object()?;
    if !version_ok(input) {
        return None;
    }
    let outcome = AskUserRecapOutcome::parse(input.get("outcome")?.as_str()?)?;
    let raw_items = input.get("items")?.as_array()?;
    if raw_items.is_empty() || raw_items.len() > ASK_USER_MAX_QUESTIONS {
        return None;
    }
    let mut items = Vec::with_capacity(raw_items.len());
    for candidate in raw_items {
        let item = candidate.as_object()?;
        let question = recap_string(item.get("question"), ASK_USER_MAX_QUESTION_LENGTH)?;
        let header = recap_string(item.get("header"), ASK_USER_MAX_HEADER_LENGTH)?;
        let answers = item.get("answers")?.as_array()?;
        let answered = outcome == AskUserRecapOutcome::Answered;
        let kind = match item.get("kind").and_then(Value::as_str) {
            Some("skipped") if answers.is_empty() => AskUserRecapKind::Skipped,
            Some("option")
                if answered
                    && answers.len() == 1
                    && recap_string(answers.first(), ASK_USER_MAX_LABEL_LENGTH).is_some() =>
            {
                AskUserRecapKind::Option
            }
            Some("multi")
                if answered
                    && !answers.is_empty()
                    && answers.len() <= ASK_USER_MAX_OPTIONS
                    && answers.iter().all(|label| recap_string(Some(label), ASK_USER_MAX_LABEL_LENGTH).is_some())
                    && answers.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>().len() == answers.len() =>
            {
                AskUserRecapKind::Multi
            }
            Some("custom")
                if answered
                    && answers.len() == 1
                    && recap_string(answers.first(), ASK_USER_RECAP_MAX_CUSTOM_LENGTH).is_some() =>
            {
                AskUserRecapKind::Custom
            }
            _ => return None,
        };
        items.push(AskUserRecapItem {
            question: question.to_owned(),
            header: header.to_owned(),
            kind,
            answers: answers.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        });
    }
    Some(AskUserQuestionRecap { outcome, items })
}
