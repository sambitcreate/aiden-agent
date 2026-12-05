//! Renderer key-value storage (TS `localStorage`) as an injected, fallible seam.

use std::cell::RefCell;
use std::collections::BTreeMap;

/// A storage failure (quota, denied access).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("storage unavailable: {0}")]
pub struct StorageError(pub String);

/// TS `Pick<Storage, "getItem" | "setItem" | "removeItem">`.
pub trait KeyValueStorage {
    /// `getItem`.
    ///
    /// # Errors
    /// When storage is unavailable.
    fn get_item(&self, key: &str) -> Result<Option<String>, StorageError>;
    /// `setItem`.
    ///
    /// # Errors
    /// When storage is unavailable or full.
    fn set_item(&self, key: &str, value: &str) -> Result<(), StorageError>;
    /// `removeItem`.
    ///
    /// # Errors
    /// When storage is unavailable.
    fn remove_item(&self, key: &str) -> Result<(), StorageError>;
}

/// In-memory storage (tests, and a process without a profile).
#[derive(Debug, Default)]
pub struct MemoryStorage {
    values: RefCell<BTreeMap<String, String>>,
}

impl MemoryStorage {
    /// Empty storage.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The raw stored value.
    #[must_use]
    pub fn raw(&self, key: &str) -> Option<String> {
        self.values.borrow().get(key).cloned()
    }
}

impl KeyValueStorage for MemoryStorage {
    fn get_item(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self.values.borrow().get(key).cloned())
    }
    fn set_item(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.values.borrow_mut().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn remove_item(&self, key: &str) -> Result<(), StorageError> {
        self.values.borrow_mut().remove(key);
        Ok(())
    }
}

impl<T: KeyValueStorage + ?Sized> KeyValueStorage for std::rc::Rc<T> {
    fn get_item(&self, key: &str) -> Result<Option<String>, StorageError> {
        (**self).get_item(key)
    }
    fn set_item(&self, key: &str, value: &str) -> Result<(), StorageError> {
        (**self).set_item(key, value)
    }
    fn remove_item(&self, key: &str) -> Result<(), StorageError> {
        (**self).remove_item(key)
    }
}
