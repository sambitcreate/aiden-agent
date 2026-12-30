//! `normalizeEditHunks` (`main/services/coding-tool-edit.ts`): the edits one `edit_file` call asks for.
//!
//! The tool that writes the file and the approval card that shows the change both read a call through
//! [`edit_hunks`], so a person never allows an edit the card left out.

use aiden_json::{JsString, Object, Value};

const NO_EDITS: &str = "edit_file requires old_string/new_string or a non-empty edits array.";
const NOT_A_LIST: &str = "edits must be an array of { old_string, new_string } objects.";

/// `EditHunk`: one replacement of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditHunk {
    /// Text to find.
    pub old_text: JsString,
    /// Text to put there.
    pub new_text: JsString,
    /// Replace every match instead of the only one.
    pub replace_all: bool,
}

/// A field that is present. `null` counts as absent, as it does once pi validated the arguments.
fn field<'a>(record: &'a Object, key: &str) -> Option<&'a Value> {
    record.get(key).filter(|value| !value.is_null())
}

/// `extractHunk`: `old_string`/`new_string`, or the names `oldText`/`newText`.
fn hunk(raw: &Value, default_replace_all: bool) -> Option<EditHunk> {
    let record = raw.as_object()?;
    let text = |name: &str, alias: &str| {
        let named = |key: &str| record.get(key).and_then(Value::as_js_string);
        named(name).or_else(|| named(alias)).cloned()
    };
    Some(EditHunk {
        old_text: text("old_string", "oldText")?,
        new_text: text("new_string", "newText")?,
        replace_all: record.get("replace_all").and_then(Value::as_bool).unwrap_or(default_replace_all),
    })
}

/// The edits of a call in the order they apply: one `old_string`/`new_string` pair, then `edits` as a
/// list, a single object, or either of them as JSON text. The error is what the model is told.
pub fn edit_hunks(args: &Value) -> Result<Vec<EditHunk>, String> {
    let record = args.as_object().ok_or(NO_EDITS)?;
    let replace_all = record.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
    let mut hunks = Vec::new();
    if ["old_string", "new_string", "oldText", "newText"].iter().any(|key| field(record, key).is_some()) {
        hunks.push(hunk(args, replace_all).ok_or("old_string and new_string must both be strings.")?);
    }
    let parsed = field(record, "edits").and_then(Value::as_js_string).map(|text| aiden_json::parse(text.as_str()));
    let list = match &parsed {
        Some(Ok(value)) => Some(value),
        Some(Err(_)) => return Err(NOT_A_LIST.to_owned()),
        None => field(record, "edits"),
    };
    if let Some(list) = list {
        let items = list.as_array().map_or(std::slice::from_ref(list), Vec::as_slice);
        for (index, item) in items.iter().enumerate() {
            let edit = hunk(item, replace_all)
                .ok_or_else(|| format!("edits[{index}] must have string old_string and new_string."))?;
            hunks.push(edit);
        }
    }
    if hunks.is_empty() {
        return Err(NO_EDITS.to_owned());
    }
    match hunks.iter().position(|hunk| hunk.old_text.is_empty()) {
        None => Ok(hunks),
        Some(_) if hunks.len() == 1 => Err("old_string must not be empty.".to_owned()),
        Some(index) => Err(format!("edits[{index}].old_string must not be empty.")),
    }
}

/// The call in the form the tool's schema declares, for one that sent `edits` as JSON text or as a
/// single object, or an edit under pi's names. Main's validator refuses the first two before its tool can
/// read them, and its hooks get an edit under names they do not look at. `None` keeps the call: it
/// already fits, or the tool has to say what is wrong with it.
pub fn with_declared_edits(args: &Object) -> Option<Object> {
    let pair = declared_pair(args);
    let edits = declared_list(args);
    if pair.is_none() && edits.is_none() {
        return None;
    }
    let mut prepared = args.clone();
    if let Some(hunk) = pair {
        prepared.remove("oldText");
        prepared.remove("newText");
        prepared.insert("old_string", Value::String(hunk.old_text));
        prepared.insert("new_string", Value::String(hunk.new_text));
    }
    if let Some(edits) = edits {
        prepared.insert("edits", edits);
    }
    Some(prepared)
}

/// The call's own pair, when it uses one of pi's names.
fn declared_pair(args: &Object) -> Option<EditHunk> {
    if !args.contains_key("oldText") && !args.contains_key("newText") {
        return None;
    }
    hunk(&Value::Object(args.clone()), false)
}

/// `edits` as the declared list, when it is not one yet.
fn declared_list(args: &Object) -> Option<Value> {
    let edits = field(args, "edits")?;
    let declared = |item: &Value| {
        let text = |key: &str| item.get(key).is_some_and(|value| value.as_js_string().is_some());
        text("old_string") && text("new_string")
    };
    if edits.as_array().is_some_and(|items| items.iter().all(declared)) {
        return None;
    }
    let mut listed = args.clone();
    for key in ["old_string", "new_string", "oldText", "newText"] {
        listed.remove(key);
    }
    let hunks = edit_hunks(&Value::Object(listed)).ok()?;
    let items = hunks.into_iter().map(|hunk| {
        let mut item = Object::new();
        item.insert("old_string", Value::String(hunk.old_text));
        item.insert("new_string", Value::String(hunk.new_text));
        item.insert("replace_all", Value::Bool(hunk.replace_all));
        Value::Object(item)
    });
    Some(Value::Array(items.collect()))
}
