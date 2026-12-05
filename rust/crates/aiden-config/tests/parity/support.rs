//! Shared fixtures: a temp base with `dot-aiden/` and `userData/`.

use std::path::{Path, PathBuf};

use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};

pub struct Base {
    dir: tempfile::TempDir,
}

impl Base {
    pub fn new(prefix: &str) -> Self {
        let dir = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("userData")).unwrap();
        Self { dir }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn portable_root(&self) -> PathBuf {
        self.path().join("dot-aiden")
    }

    pub fn user_data(&self) -> PathBuf {
        self.path().join("userData")
    }

    pub fn portable_file(&self) -> PathBuf {
        self.portable_root().join("config.json")
    }

    pub fn local_file(&self) -> PathBuf {
        self.user_data().join("config.json")
    }

    pub fn roots(&self) -> ConfigRoots {
        ConfigRoots { portable: self.portable_root(), user_data: self.user_data(), home: self.path().to_path_buf() }
    }

    pub fn stores(&self) -> PortableConfigStores {
        PortableConfigStores::new(self.roots(), StoreHooks::default())
    }

    pub fn stores_with(&self, hooks: StoreHooks) -> PortableConfigStores {
        PortableConfigStores::new(self.roots(), hooks)
    }
}
