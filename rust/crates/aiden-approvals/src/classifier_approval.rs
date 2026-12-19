//! Port of `renderer/shared/classifier-approval.ts` and the approval half of
//! `main/services/pi-model-tools.ts`: what a `classify` call sends, reviewed in full.
//!
//! Full classification inputs stay on the owning desktop approval surface.

use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size};
use aiden_json::{Object, Value, json};

use crate::text::{js_trim, utf16_len};

/// Most bytes of compact JSON the state, or the questions, may take.
pub const CLASSIFIER_JSON_BYTES: usize = 32_768;

const KIND: &str = "model-classification";
const KEYS: [&str; 9] = [
    "kind",
    "modelId",
    "payloadComplete",
    "providerId",
    "providerLabel",
    "questionsBytes",
    "questionsJson",
    "stateBytes",
    "stateJson",
];

/// The whole payload of one `classify` call, as the approval card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifierApprovalDetails {
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub state_json: String,
    pub questions_json: String,
    pub state_bytes: usize,
    pub questions_bytes: usize,
}

impl ClassifierApprovalDetails {
    /// The `details` record of the pending approval.
    pub fn to_value(&self) -> Value {
        json!({
            "kind": KIND,
            "providerId": self.provider_id.as_str(),
            "providerLabel": self.provider_label.as_str(),
            "modelId": self.model_id.as_str(),
            "stateJson": self.state_json.as_str(),
            "questionsJson": self.questions_json.as_str(),
            "stateBytes": self.state_bytes as f64,
            "questionsBytes": self.questions_bytes as f64,
            "payloadComplete": true,
        })
    }
}

/// What an approval claims about classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassifierApprovalState {
    NotClassifier,
    Valid(ClassifierApprovalDetails),
    /// Claimed, but missing or damaged: it can never be allowed.
    Invalid,
}

fn direction_control(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Compact size of a JSON object's text, when it is one within the cap.
fn json_bytes(text: &str) -> Option<usize> {
    if utf16_len(text) > CLASSIFIER_JSON_BYTES * 6 {
        return None;
    }
    let decoded = aiden_json::parse(text).ok().filter(Value::is_object)?;
    Some(aiden_json::to_string(&decoded).len()).filter(|bytes| *bytes <= CLASSIFIER_JSON_BYTES)
}

/// `isClassifierApprovalDetails`: exactly the known fields, readable recipient labels, and byte
/// counts that match the payload they describe.
pub fn parse_classifier_approval_details(value: &Value) -> Option<ClassifierApprovalDetails> {
    let input = value.as_object()?;
    if input.len() != KEYS.len() || !KEYS.iter().all(|key| input.contains_key(key)) {
        return None;
    }
    let string = |key: &str| input.get(key).and_then(Value::as_str);
    // Control and direction characters are refused in recipient labels; payload JSON escapes these.
    let label = |key: &str, maximum: usize| {
        string(key)
            .filter(|entry| {
                !js_trim(entry).is_empty()
                    && utf16_len(entry) <= maximum
                    && !entry.chars().any(|c| c.is_control() || direction_control(c))
            })
            .map(str::to_owned)
    };
    let payload = |json_key: &str, bytes_key: &str| {
        let text = string(json_key)?;
        let bytes = json_bytes(text)?;
        (input.get(bytes_key).and_then(Value::as_f64) == Some(bytes as f64)).then(|| (text.to_owned(), bytes))
    };
    if string("kind") != Some(KIND) || input.get("payloadComplete").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let (state_json, state_bytes) = payload("stateJson", "stateBytes")?;
    let (questions_json, questions_bytes) = payload("questionsJson", "questionsBytes")?;
    Some(ClassifierApprovalDetails {
        provider_id: label("providerId", 128)?,
        provider_label: label("providerLabel", 512)?,
        model_id: label("modelId", 256)?,
        state_json,
        questions_json,
        state_bytes,
        questions_bytes,
    })
}

/// `classifierApprovalState`: a missing or damaged payload must never fall back to a summary-only
/// Allow button.
pub fn classifier_approval_state(tool_name: &str, details: Option<&Value>) -> ClassifierApprovalState {
    let kind = details.and_then(Value::as_object).and_then(|d| d.get("kind")).and_then(Value::as_str);
    if tool_name != "classify" && kind != Some(KIND) {
        return ClassifierApprovalState::NotClassifier;
    }
    details
        .and_then(parse_classifier_approval_details)
        .map_or(ClassifierApprovalState::Invalid, ClassifierApprovalState::Valid)
}

/// A `classify` call, normalized: the reviewed state and questions are the provider's inputs.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierRequest {
    pub provider: String,
    pub model_id: String,
    pub state: Value,
    pub questions: Value,
}

fn text(value: Option<&Value>, limit: usize, label: &str, empty: bool) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .filter(|text| (empty || !js_trim(text).is_empty()) && text.len() <= limit)
        .map(str::to_owned)
        .ok_or_else(|| format!("Invalid {label}."))
}

fn only<'a>(record: &'a Object, allowed: &[&str], label: &str) -> Result<&'a Object, String> {
    if record.keys().all(|key| allowed.contains(&key.as_str())) {
        Ok(record)
    } else {
        Err(format!("Invalid {label} fields."))
    }
}

fn json_object(value: Option<&Value>, label: &str) -> Result<Object, String> {
    let bounds =
        JsonCopyBounds { max_nodes: 4096, max_depth: 16, max_size: CLASSIFIER_JSON_BYTES as i64, measure: utf8_size };
    let output = value
        .and_then(|value| copy_bounded_json(value, &bounds))
        .ok_or_else(|| format!("Invalid {label}: expected plain JSON within its size, depth and node limits."))?;
    // The copy's size charge omits escape expansion; measure the exact encoding.
    if aiden_json::to_string(&output).len() > CLASSIFIER_JSON_BYTES {
        return Err(format!("Invalid {label}: JSON limits exceeded."));
    }
    match output {
        Value::Object(object) => Ok(object),
        _ => Err(format!("Invalid {label}: expected a JSON object.")),
    }
}

fn question(raw: &Value) -> Result<Value, String> {
    let question = raw.as_object().ok_or("Invalid question fields.")?;
    let question = only(question, &["type", "instructions", "criteria"], "question")?;
    let instructions = text(question.get("instructions"), 4096, "question instructions", false)?;
    let criteria = question.get("criteria");
    let kind = question.get("type").and_then(Value::as_str).unwrap_or_default();
    let criteria = match kind {
        "score" => {
            let items = criteria
                .and_then(Value::as_array)
                .filter(|items| (2..=32).contains(&items.len()))
                .ok_or("A score question needs 2 to 32 criteria.")?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(Value::from(text(Some(item), 2048, "score criterion", true)?));
            }
            Value::Array(out)
        }
        "choice" | "bool" => {
            let items = criteria.and_then(Value::as_object).ok_or("Question criteria must be an object.")?;
            let fits = if kind == "bool" {
                items.len() == 2 && items.contains_key("true") && items.contains_key("false")
            } else {
                (2..=32).contains(&items.len())
            };
            if !fits {
                return Err("Invalid question criteria.".to_owned());
            }
            let mut out = Object::new();
            for (label, description) in items {
                let label = text(Some(&Value::from(label.as_str())), 64, "choice label", false)?;
                out.insert(label, Value::from(text(Some(description), 2048, "criterion", true)?));
            }
            if kind == "bool" {
                // The yes and no criteria always go in this order.
                json!({
                    "true": out.get("true").cloned().unwrap_or_default(),
                    "false": out.get("false").cloned().unwrap_or_default(),
                })
            } else {
                Value::Object(out)
            }
        }
        _ => return Err("Question type must be choice, score, or bool.".to_owned()),
    };
    Ok(json!({ "type": kind, "instructions": instructions, "criteria": criteria }))
}

fn questions(value: Option<&Value>) -> Result<Object, String> {
    let input = json_object(value, "questions")?;
    if !(1..=16).contains(&input.len()) {
        return Err("Classification requires 1 to 16 questions.".to_owned());
    }
    let mut output = Object::new();
    for (key, raw) in &input {
        let name = text(Some(&Value::from(key.as_str())), 64, "question name", false)?;
        output.insert(name, question(raw)?);
    }
    Ok(output)
}

/// `parsePiClassifierRequest`: shared normalization makes the reviewed state and questions
/// identical to the provider's inputs.
pub fn parse_classifier_request(args: &Value) -> Result<ClassifierRequest, String> {
    let input = args.as_object().ok_or("Invalid classification request fields.")?;
    let input = only(input, &["provider", "model", "state", "questions"], "classification request")?;
    Ok(ClassifierRequest {
        provider: text(input.get("provider"), 128, "provider", false)?,
        model_id: text(input.get("model"), 256, "model", false)?,
        state: Value::Object(json_object(input.get("state"), "classifier state")?),
        questions: Value::Object(questions(input.get("questions"))?),
    })
}

/// JSON with its direction controls visible, without removing or changing any input.
fn display(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if direction_control(c) {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// `classifierApprovalFor`: the full disclosure of a `classify` call, or why it can't be shown.
pub fn classifier_approval_for(
    args: &Value,
    provider_label: Option<&str>,
) -> Result<ClassifierApprovalDetails, String> {
    let request = parse_classifier_request(args)?;
    let (state, questions) = (aiden_json::to_string(&request.state), aiden_json::to_string(&request.questions));
    let details = ClassifierApprovalDetails {
        provider_label: provider_label.unwrap_or(&request.provider).to_owned(),
        provider_id: request.provider,
        model_id: request.model_id,
        state_json: display(&state),
        questions_json: display(&questions),
        state_bytes: state.len(),
        questions_bytes: questions.len(),
    };
    parse_classifier_approval_details(&details.to_value())
        .ok_or_else(|| "The complete classification payload cannot be displayed safely.".to_owned())
}
