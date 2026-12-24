//! Pi stores a changed document as a delta on its last full value (chord's wire format).

use std::collections::HashMap;

use serde_json::Value;

/// The value `path` names, or `None` when the document has no such place.
fn at<'a>(root: &'a mut Value, path: &[Value]) -> Option<&'a mut Value> {
    path.iter().try_fold(root, |node, segment| match segment {
        Value::String(key) => node.as_object_mut()?.get_mut(key),
        _ => node.as_array_mut()?.get_mut(usize::try_from(segment.as_u64()?).ok()?),
    })
}

/// Where the first `units` UTF-16 code units of `text` end: its length when it is shorter, `None` when
/// they end inside a character.
fn byte_offset(text: &str, units: usize) -> Option<usize> {
    let mut seen = 0;
    for (offset, character) in text.char_indices() {
        if seen >= units {
            return (seen == units).then_some(offset);
        }
        seen += character.len_utf16();
    }
    (seen <= units).then_some(text.len())
}

/// Applies one stored change batch (chord's delta wire format). `None` when any step does not fit.
pub(super) fn apply_changes(root: &mut Value, batch: &Value, names: &mut HashMap<u64, Vec<Value>>) -> Option<()> {
    let index = |value: &Value| usize::try_from(value.as_u64()?).ok();
    let mut previous: Option<Vec<Value>> = None;
    for change in batch.as_array()? {
        let change = change.as_array()?;
        let (verb, rest) = change.split_first()?;
        let verb = verb.as_str()?;
        if verb == "r" {
            *root = rest.first()?.clone();
            names.clear();
            previous = None;
            continue;
        }
        if verb == "#" {
            names.insert(rest.first()?.as_u64()?, rest.get(1)?.as_array()?.clone());
            continue;
        }
        let arguments = match verb {
            "s" | "m" | "a" | "t" => 1,
            "d" => 0,
            "p" => 3,
            _ => return None,
        };
        // A change without its path is on the same path as the one before it.
        let (path, rest) = if rest.len() == arguments {
            (previous.take()?, rest)
        } else {
            let (path, rest) = rest.split_first()?;
            let path = match path {
                Value::Array(path) => path.clone(),
                named => names.get(&named.as_u64()?)?.clone(),
            };
            (path, rest)
        };
        match verb {
            "p" => {
                let list = at(root, &path)?.as_array_mut()?;
                let start = index(rest.first()?)?.min(list.len());
                let end = start.saturating_add(index(rest.get(1)?)?).min(list.len());
                list.splice(start..end, rest.get(2)?.as_array()?.iter().cloned());
            }
            "m" => {
                let list = at(root, &path)?.as_array_mut()?;
                let order = rest.first()?.as_array()?;
                let moved = order.iter().map(|from| list.get(index(from)?).cloned()).collect::<Option<Vec<_>>>()?;
                if moved.len() != list.len() {
                    return None;
                }
                *list = moved;
            }
            // How Pi saves an answer as it is written, and the output of a tool that is still running.
            "a" | "t" => {
                path.last()?;
                let Value::String(text) = at(root, &path)? else { return None };
                if verb == "a" {
                    text.push_str(rest.first()?.as_str()?);
                } else {
                    let cut = byte_offset(text, index(rest.first()?)?)?;
                    text.drain(..cut);
                }
            }
            _ => {
                let (last, parent) = path.split_last()?;
                match (at(root, parent)?, last) {
                    (Value::Object(object), Value::String(key)) => {
                        if verb == "s" {
                            object.insert(key.clone(), rest.first()?.clone());
                        } else {
                            object.remove(key);
                        }
                    }
                    (Value::Array(list), place) => {
                        // One past the end adds an element, such as an answer's next block.
                        let place = index(place).filter(|place| *place <= list.len())?;
                        if verb == "s" {
                            let value = rest.first()?.clone();
                            match list.get_mut(place) {
                                Some(old) => *old = value,
                                None => list.push(value),
                            }
                        } else if place < list.len() {
                            list.remove(place);
                        } else {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
        }
        previous = Some(path);
    }
    Some(())
}
