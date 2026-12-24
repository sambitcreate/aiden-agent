//! Durable writes, safe reads, private storage, `DataStore<T>` and the serial queue.
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port/storage.md section 3.3). Ports
//! `main/services/durable-fs.ts`, `regular-file-read.ts`, `private-storage.ts`, `data-store.ts`
//! and `main/shared/serial-queue.ts`. Every file this crate writes is byte-compatible with the TS
//! stores so either app can open the profile the other wrote.
//!
//! - [`write_file_atomic`] / [`write_json_atomic`]: stage, flush, rename or exclusive hard link,
//!   flush the directory. Flush policy (master plan D19) and the measured append-path cost are in
//!   [`durable`].
//! - [`read_regular_file`]: `O_NOFOLLOW | O_NONBLOCK`, regular-file check, size ceiling,
//!   optional single-link identity.
//! - [`ensure_private_directory`] / [`harden_private_file`]: 0700 directories, 0600 files,
//!   owner and hard-link checks.
//! - [`DataStore`]: the generic JSON document store with the TS options, recovery-file names,
//!   rescue copies and external-change detection. Other crates (limits, tool-approval rules,
//!   remote host) build their stores on it.
//! - [`VersionedJsonFile`]: a versioned document shared with the Electron app, with a last-good
//!   backup and isolation from newer schema versions.
//! - [`BlobFolder`]: the payload files beside an index, one private file each.
//! - [`path_containment`]: the one `isPathInside` check, lexical and through symlinks.
//! - [`DurableIo`]: fault-injection seam for flush, rename and link failures.

#![forbid(unsafe_code)]

pub mod blob_folder;
pub mod durable;
pub mod error;
pub mod path_containment;
pub mod private;
pub mod private_sqlite;
pub mod queue;
pub mod read;
pub mod sha256;
pub mod sqlite;
pub mod store;
pub mod time;
pub mod versioned_json;

pub use blob_folder::BlobFolder;
pub use durable::{
    DurableIo, FullSyncIo, RealIo, SyncPolicy, WriteAtomic, WriteJson, parent_of, staged_path_for, sync_directory,
    sync_file, sync_path, write_file_atomic, write_json_atomic,
};
pub use error::{ReadError, StoreError, io_code};
pub use private::{
    Existing, PrivateDirectoryResolution, RealStorageIo, StorageIo, SymlinkHop, ensure_private_directory,
    ensure_private_directory_with, harden_private_file, harden_private_file_with,
};
pub use private_sqlite::PrivateSqliteFile;
pub use queue::SerialQueue;
pub use read::{
    FileIdentity, O_NOFOLLOW, create_no_follow, decode_utf8, open_no_follow, read_regular_file, read_regular_utf8_file,
};
pub use store::{
    DataStore, DataStoreOptions, PublicationReceipt, PublicationState, is_data_store_recovery_file, json_text,
};
pub use versioned_json::{VersionedJsonFile, VersionedJsonOptions};
