//! `ProfileService`: the profile name shown on the profile and onboarding's first step.

use std::sync::Arc;

use aiden_config::{PortableConfigStores, ProfileNameError, SettingsWriteError, validate_profile_name};
use aiden_json::{Object, Value};

/// Why a profile change failed.
#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error(transparent)]
    Name(#[from] ProfileNameError),
    #[error(transparent)]
    Write(#[from] SettingsWriteError),
    #[error(transparent)]
    Store(#[from] aiden_fs::StoreError),
}

/// The profile service.
#[derive(Clone)]
pub struct ProfileService {
    stores: Arc<PortableConfigStores>,
}

impl std::fmt::Debug for ProfileService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileService").finish_non_exhaustive()
    }
}

impl ProfileService {
    /// A service over `stores`.
    #[must_use]
    pub fn new(stores: Arc<PortableConfigStores>) -> Self {
        Self { stores }
    }

    /// The saved name, normalized.
    ///
    /// # Errors
    /// The store's read error.
    pub fn name(&self) -> Result<Option<String>, ProfileError> {
        Ok(self.stores.profile_name()?)
    }

    /// Whether onboarding's profile step is satisfied.
    ///
    /// # Errors
    /// The store's read error.
    pub fn ready(&self) -> Result<bool, ProfileError> {
        Ok(self.name()?.is_some_and(|n| !n.is_empty()))
    }

    /// Validates and saves a name; returns the normalized name.
    ///
    /// # Errors
    /// The name's validation error, or the write error.
    pub fn set_name(&self, value: &str) -> Result<String, ProfileError> {
        let name = validate_profile_name(value)?;
        let mut patch = Object::new();
        patch.insert("profileName", Value::from(name.as_str()));
        self.stores.patch_settings(patch)?;
        Ok(name)
    }
}
