use aiden_json::{Object, Value};

/// Every tool main publishes, by name, then by the variant it depends on
/// (`parity/fixtures/tool-schemas/declarations.json`, which main's own factories wrote).
pub fn published_tools() -> Object {
    let text = crate::repo_file("rust/parity/fixtures/tool-schemas/declarations.json");
    let file = aiden_json::parse(&text).unwrap_or_else(|e| panic!("declarations.json: {e}"));
    match file.get("tools").and_then(Value::as_object) {
        Some(tools) => tools.clone(),
        None => panic!("declarations.json has no tools"),
    }
}

/// Lists where `here` differs from `main`. The order of keywords is free; the order of a tool's
/// properties is not, because the model reads them in that order.
fn compare(main: &Value, here: &Value, path: &str, found: &mut Vec<String>) {
    match (main, here) {
        (Value::Object(main), Value::Object(here)) => {
            for (key, value) in main.iter() {
                match here.get(key) {
                    Some(ours) => compare(value, ours, &format!("{path}.{key}"), found),
                    None => found.push(format!("{path}.{key} is missing: {}", aiden_json::to_string(value))),
                }
            }
            for (key, value) in here.iter().filter(|(key, _)| main.get(key).is_none()) {
                found.push(format!("{path}.{key} is not main's: {}", aiden_json::to_string(value)));
            }
            let order = |object: &Object| object.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
            if path.ends_with(".properties") && main.len() == here.len() && order(main) != order(here) {
                found.push(format!("{path} is in the order {:?}, not {:?}", order(here), order(main)));
            }
        }
        (Value::Array(main), Value::Array(here)) if main.len() == here.len() => {
            for (index, (main, here)) in main.iter().zip(here).enumerate() {
                compare(main, here, &format!("{path}[{index}]"), found);
            }
        }
        _ if main != here => {
            found.push(format!(
                "{path}\n  main: {}\n  here: {}",
                aiden_json::to_string(main),
                aiden_json::to_string(here)
            ));
        }
        _ => {}
    }
}

/// How a declared tool differs from the `variant` main publishes; `None` when it is the same.
pub fn published_difference(name: &str, variant: &str, description: &str, parameters: &Value) -> Option<String> {
    let tools = published_tools();
    let Some(main) = tools.get(name).and_then(|variants| variants.get(variant)) else {
        return Some(format!("{name}: main publishes no `{variant}`"));
    };
    let mut found = Vec::new();
    compare(main.get("description").unwrap_or(&Value::Null), &Value::from(description), "description", &mut found);
    compare(main.get("parameters").unwrap_or(&Value::Null), parameters, "parameters", &mut found);
    (!found.is_empty()).then(|| format!("{name} ({variant}): {}", found.join("\n")))
}

/// How a declared tool differs from every variant main publishes; `None` when one is the same.
pub fn published_nowhere(name: &str, description: &str, parameters: &Value) -> Option<String> {
    let tools = published_tools();
    let Some(variants) = tools.get(name).and_then(Value::as_object) else {
        return Some(format!("{name}: main publishes no such tool"));
    };
    let mut nearest: Option<String> = None;
    for (variant, _) in variants.iter() {
        let difference = published_difference(name, variant, description, parameters)?;
        if nearest.as_ref().is_none_or(|before| difference.len() < before.len()) {
            nearest = Some(difference);
        }
    }
    nearest
}

/// Asserts that a tool is declared with main's words and main's schema.
#[track_caller]
pub fn assert_published(name: &str, variant: &str, description: &str, parameters: &Value) {
    if let Some(difference) = published_difference(name, variant, description, parameters) {
        panic!("{difference}");
    }
}
