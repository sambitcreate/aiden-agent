//! [`Object`]: a JSON object with JavaScript's own-key order.

use indexmap::IndexMap;
use indexmap::map::{IntoIter, Iter, IterMut, Keys, Values};

use crate::Value;

/// A JSON object whose keys iterate in JavaScript's order: array-index keys (`"0"`, `"7"`, up to
/// 2^32 - 2) ascending first, then every other key in insertion order. Re-inserting a key keeps
/// its position and replaces the value, as `obj[key] = value` does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Object {
    map: IndexMap<String, Value>,
    /// How many leading entries are array-index keys.
    index_keys: usize,
}

/// The array index a key names, when it is one (`ToString(ToUint32(key)) == key` and not
/// 2^32 - 1).
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    (n < u64::from(u32::MAX)).then_some(n as u32)
}

impl Object {
    /// An empty object.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the object has no keys.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Set `key` to `value`, keeping JavaScript's key order. Returns the previous value.
    pub fn insert(&mut self, key: impl Into<String>, value: Value) -> Option<Value> {
        let key = key.into();
        if let Some(slot) = self.map.get_mut(&key) {
            return Some(std::mem::replace(slot, value));
        }
        match array_index(&key) {
            Some(n) => {
                let pos = self.map.keys().take(self.index_keys).position(|k| array_index(k).is_some_and(|m| m > n));
                let pos = pos.unwrap_or(self.index_keys);
                self.map.shift_insert(pos, key, value);
                self.index_keys += 1;
            }
            None => {
                self.map.insert(key, value);
            }
        }
        None
    }

    /// Remove `key`, keeping the order of the rest.
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        let index = self.map.get_index_of(key)?;
        if index < self.index_keys {
            self.index_keys -= 1;
        }
        self.map.shift_remove_index(index).map(|(_, v)| v)
    }

    /// The value at `key`.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.map.get(key)
    }

    /// The value at `key`, mutably.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.map.get_mut(key)
    }

    /// Whether `key` is an own key.
    pub fn contains_key(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    /// Keys in order.
    pub fn keys(&self) -> Keys<'_, String, Value> {
        self.map.keys()
    }

    /// Values in key order.
    pub fn values(&self) -> Values<'_, String, Value> {
        self.map.values()
    }

    /// Entries in order.
    pub fn iter(&self) -> Iter<'_, String, Value> {
        self.map.iter()
    }

    /// Entries in order, values mutable.
    pub fn iter_mut(&mut self) -> IterMut<'_, String, Value> {
        self.map.iter_mut()
    }

    /// Keep only the entries `keep` accepts, in order.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &mut Value) -> bool) {
        self.map.retain(|k, v| keep(k, v));
        self.index_keys = self.map.keys().take_while(|k| array_index(k).is_some()).count();
    }

    /// Gives back the room that growing and [`Object::retain`] left unused, in the values too.
    pub fn shrink_to_fit(&mut self) {
        self.map.shrink_to_fit();
        self.map.values_mut().for_each(Value::shrink_to_fit);
    }
}

impl<'a> IntoIterator for &'a Object {
    type Item = (&'a String, &'a Value);
    type IntoIter = Iter<'a, String, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.map.iter()
    }
}

impl IntoIterator for Object {
    type Item = (String, Value);
    type IntoIter = IntoIter<String, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.map.into_iter()
    }
}

impl<K: Into<String>> FromIterator<(K, Value)> for Object {
    fn from_iter<I: IntoIterator<Item = (K, Value)>>(iter: I) -> Self {
        let mut object = Object::new();
        for (k, v) in iter {
            object.insert(k, v);
        }
        object
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_index_keys_come_first_in_ascending_order() {
        let mut o = Object::new();
        o.insert("b", Value::Null);
        o.insert("10", Value::Null);
        o.insert("a", Value::Null);
        o.insert("2", Value::Null);
        o.insert("01", Value::Null);
        o.insert("4294967295", Value::Null);
        let keys: Vec<_> = o.keys().map(String::as_str).collect();
        assert_eq!(keys, ["2", "10", "b", "a", "01", "4294967295"]);
        o.insert("b", Value::Bool(true));
        assert_eq!(o.keys().next().map(String::as_str), Some("2"));
        assert_eq!(o.get("b"), Some(&Value::Bool(true)));
        o.remove("2");
        o.insert("3", Value::Null);
        let keys: Vec<_> = o.keys().map(String::as_str).collect();
        assert_eq!(keys, ["3", "10", "b", "a", "01", "4294967295"]);
    }
}
