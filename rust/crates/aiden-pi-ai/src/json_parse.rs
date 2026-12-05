//! `utils/json-parse.js`: lenient parsing of model-written JSON.

use aiden_json::{Object, Value};

use crate::streaming_json::StreamingJsonParser;

const VALID_ESCAPES: [char; 8] = ['"', '\\', '/', 'b', 'f', 'n', 'r', 't'];

fn escape_control(c: char) -> String {
    match c {
        '\u{8}' => "\\b".to_owned(),
        '\u{c}' => "\\f".to_owned(),
        '\n' => "\\n".to_owned(),
        '\r' => "\\r".to_owned(),
        '\t' => "\\t".to_owned(),
        other => format!("\\u{:04x}", u32::from(other)),
    }
}

/// `repairJson(json)`: escape raw control characters in strings and double backslashes before
/// invalid escape characters.
pub fn repair_json(json: &str) -> String {
    let chars: Vec<char> = json.chars().collect();
    let mut repaired = String::with_capacity(json.len());
    let mut in_string = false;
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if !in_string {
            repaired.push(c);
            in_string = c == '"';
            index += 1;
            continue;
        }
        if c == '"' {
            repaired.push(c);
            in_string = false;
        } else if c == '\\' {
            match chars.get(index + 1) {
                None => repaired.push_str("\\\\"),
                Some('u')
                    if chars.len() >= index + 6 && chars[index + 2..index + 6].iter().all(char::is_ascii_hexdigit) =>
                {
                    repaired.push_str("\\u");
                    repaired.extend(&chars[index + 2..index + 6]);
                    index += 5;
                }
                Some(next) if VALID_ESCAPES.contains(next) => {
                    repaired.push('\\');
                    repaired.push(*next);
                    index += 1;
                }
                Some(_) => repaired.push_str("\\\\"),
            }
        } else if u32::from(c) <= 0x1f {
            repaired.push_str(&escape_control(c));
        } else {
            repaired.push(c);
        }
        index += 1;
    }
    repaired
}

/// `parseJsonWithRepair(json)`.
pub fn parse_json_with_repair(json: &str) -> Result<Value, aiden_json::ParseError> {
    match aiden_json::parse(json) {
        Ok(v) => Ok(v),
        Err(error) => {
            let repaired = repair_json(json);
            if repaired != json { aiden_json::parse(&repaired) } else { Err(error) }
        }
    }
}

/// `parseToolCallArguments(json)`: `(arguments, argumentsError)`.
///
/// The error text follows pi's shape (`<message>\n\nReceived arguments:\n<json>`); the parse
/// message itself comes from `aiden_json`, not V8, so its wording can differ.
pub fn parse_tool_call_arguments(json: &str) -> (Object, Option<String>) {
    if json.trim().is_empty() {
        return (Object::new(), None);
    }
    let message = match parse_json_with_repair(json) {
        Ok(Value::Object(object)) => return (object, None),
        Ok(_) => "Tool arguments must be a JSON object".to_owned(),
        Err(error) => error.to_string(),
    };
    (Object::new(), Some(format!("{message}\n\nReceived arguments:\n{json}")))
}

/// `parseStreamingJson(partial)`: always an object-or-value, `{}` when nothing parses.
pub fn parse_streaming_json(partial: &str) -> Value {
    if partial.trim().is_empty() {
        return Value::Object(Object::new());
    }
    if let Ok(v) = parse_json_with_repair(partial) {
        return v;
    }
    let mut parser = StreamingJsonParser::default();
    parser.append(partial);
    parser.snapshot().unwrap_or_else(|| Value::Object(Object::new()))
}
