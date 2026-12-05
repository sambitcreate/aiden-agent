//! [`JsRecord`]: a typed map with JavaScript's own-key order, so documents re-serialize
//! byte-for-byte as TS writes them.

use indexmap::IndexMap;

/// Keys iterate as a JS object's do: array-index keys ascending first, then insertion order.
#[derive(Debug, Clone, PartialEq)]
pub struct JsRecord<V> {
    map: IndexMap<String, V>,
    index_keys: usize,
}

impl<V> Default for JsRecord<V> {
    fn default() -> Self {
        Self { map: IndexMap::new(), index_keys: 0 }
    }
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = key.parse().ok()?;
    u32::try_from(n).ok().filter(|n| *n < u32::MAX)
}

impl<V> JsRecord<V> {
    /// An empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// `record[key] = value`: an existing key keeps its place.
    pub fn insert(&mut self, key: impl Into<String>, value: V) {
        let key = key.into();
        if let Some(slot) = self.map.get_mut(&key) {
            *slot = value;
            return;
        }
        match array_index(&key) {
            Some(n) => {
                let pos = self
                    .map
                    .keys()
                    .take(self.index_keys)
                    .position(|k| array_index(k).is_some_and(|m| m > n))
                    .unwrap_or(self.index_keys);
                self.map.shift_insert(pos, key, value);
                self.index_keys += 1;
            }
            None => {
                self.map.insert(key, value);
            }
        }
    }

    /// `delete record[key]`.
    pub fn remove(&mut self, key: &str) -> Option<V> {
        let index = self.map.get_index_of(key)?;
        if index < self.index_keys {
            self.index_keys -= 1;
        }
        self.map.shift_remove_index(index).map(|(_, v)| v)
    }

    /// `record[key]`.
    pub fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }

    /// Mutable `record[key]`.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.map.get_mut(key)
    }

    /// `Object.hasOwn(record, key)`.
    pub fn contains_key(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    /// `Object.entries(record)`.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.map.iter()
    }

    /// `Object.keys(record)`.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.map.keys()
    }

    /// `Object.values(record)`.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.map.values()
    }

    /// Mutable values.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.map.values_mut()
    }
}
