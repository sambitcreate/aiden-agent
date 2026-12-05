//! A temp profile with migrated stores.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_config::{ConfigRoots, Migration, PortableConfigStores, StoreHooks};
use aiden_core::Platform;
use aiden_json::Value;
use aiden_settings_service::{SettingsEffects, SettingsService};

pub struct Profile {
    dir: tempfile::TempDir,
}

#[allow(dead_code, reason = "each test binary uses part of the fixture")]
impl Profile {
    pub fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("aiden-settings-").tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("userData")).unwrap();
        Self { dir }
    }

    pub fn roots(&self) -> ConfigRoots {
        ConfigRoots {
            portable: self.dir.path().join("dot-aiden"),
            user_data: self.dir.path().join("userData"),
            home: self.dir.path().to_path_buf(),
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.dir.path().join("userData").join("settings.json")
    }

    pub fn stores_unmigrated(&self) -> Arc<PortableConfigStores> {
        Arc::new(PortableConfigStores::new(self.roots(), StoreHooks::default()))
    }

    pub fn stores(&self) -> Arc<PortableConfigStores> {
        let stores = self.stores_unmigrated();
        assert_eq!(stores.ensure_migrated(), Migration::Complete);
        stores
    }

    pub fn settings_service(&self, effects: Arc<dyn SettingsEffects>) -> SettingsService {
        SettingsService::new(self.stores(), Platform::Linux, effects)
    }

    pub fn write_settings(&self, value: Value) {
        std::fs::write(self.settings_file(), aiden_json::to_string_pretty(&value)).unwrap();
    }

    pub fn read_settings(&self) -> Value {
        aiden_json::parse(&std::fs::read_to_string(self.settings_file()).unwrap()).unwrap()
    }
}
