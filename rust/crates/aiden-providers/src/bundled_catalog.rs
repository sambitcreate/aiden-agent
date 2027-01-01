//! The models.dev list that ships with the app (`resources/model-capabilities.json`, main's
//! `models-catalog.ts`): what a model reads, how much, and at which price. It is read from disk once
//! per process and never downloaded.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use aiden_json::{Object, Value};

use crate::catalog::{ModelCatalog, is_non_chat_description, pack_row, packed_model_catalog, validate_packed_row};

const FILE: &str = "model-capabilities.json";
/// `MAX_MODELS_DEV_SNAPSHOT_BYTES`.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// What the lookups read of a model. The rest (about half of the file) is not kept in memory.
const KEPT: [&str; 12] = [
    "name",
    "family",
    "attachment",
    "reasoning",
    "tool_call",
    "open_weights",
    "modalities",
    "limit",
    "cost",
    "knowledge",
    "release_date",
    "canonical_model_id",
];

/// `{ provider: { "models": { model: { … } } } }`, as [`aiden_json::parse_bytes_keeping`] counts.
const PROVIDER_DEPTH: usize = 2;
const MODEL_DEPTH: usize = 4;

static SHIPPED: OnceLock<Arc<ModelCatalog>> = OnceLock::new();

/// The file beside the installed program (`Contents/Resources` in the macOS app, `resources`
/// elsewhere), else the one of the source checkout.
fn shipped_file() -> PathBuf {
    let program = std::env::current_exe().ok().map(|program| program.canonicalize().unwrap_or(program));
    program
        .and_then(|program| installed_file(program.parent()?))
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources").join(FILE))
}

fn installed_file(program_folder: &Path) -> Option<PathBuf> {
    let places = ["../Resources", "resources", "."];
    places.iter().map(|place| program_folder.join(place).join(FILE)).find(|file| file.exists())
}

fn read(path: &Path) -> Result<ModelCatalog, String> {
    let at = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    let file = std::fs::File::open(path).map_err(|error| at(&error))?;
    let metadata = file.metadata().map_err(|error| at(&error))?;
    let is_file = metadata.is_file();
    // As large as the file, not the next doubling after it.
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len().min(MAX_BYTES)).unwrap_or_default() + 1);
    if is_file {
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|error| at(&error))?;
    }
    if !is_file || bytes.len() as u64 > MAX_BYTES {
        return Err(at(&"not a file of a usable size"));
    }
    let mut damaged = None;
    let list = aiden_json::parse_bytes_keeping(&bytes, &mut |depth, object| {
        keep_what_is_read(depth, object, &mut damaged);
    });
    let list = list.map_err(|error| at(&error))?;
    damaged.map_or_else(|| packed_model_catalog(list), Err).map_err(|error| at(&error))
}

/// Takes the rest out of each provider and each model as soon as it is read, and keeps a model as text:
/// the whole list in memory is ten times its file.
fn keep_what_is_read(depth: usize, object: &mut Object, damaged: &mut Option<String>) {
    match depth {
        PROVIDER_DEPTH => object.retain(|name, _| name == "models"),
        MODEL_DEPTH => {
            object.retain(|name, value| {
                KEPT.contains(&name) || (name == "description" && value.as_str().is_none_or(is_non_chat_description))
            });
            let row = Value::Object(std::mem::take(object));
            if let Err(error) = validate_packed_row(&row) {
                damaged.get_or_insert(error);
            }
            *object = pack_row(&row);
        }
        _ => {}
    }
}

/// The catalog in `path`. A file that is missing or damaged gives an empty one and calls `report`.
fn load(path: &Path, report: impl FnOnce(&str)) -> Arc<ModelCatalog> {
    Arc::new(read(path).unwrap_or_else(|error| {
        report(&error);
        ModelCatalog::new()
    }))
}

/// The shipped list. The first caller reads it (about a tenth of a second); callers that come
/// meanwhile wait for it. The window uses [`shipped_catalog_if_ready`].
pub fn shipped_catalog() -> Arc<ModelCatalog> {
    let read = || load(&shipped_file(), |error| eprintln!("aiden: the shipped model list could not be read: {error}"));
    Arc::clone(SHIPPED.get_or_init(read))
}

/// The shipped list, if it is read already.
pub fn shipped_catalog_if_ready() -> Option<Arc<ModelCatalog>> {
    SHIPPED.get().cloned()
}

/// Reads the shipped list on a thread of its own and calls `read` after that, on that thread. Does
/// nothing when it is there already.
pub fn preload_shipped_catalog(read: impl FnOnce() + Send + 'static) {
    if SHIPPED.get().is_some() {
        return;
    }
    let started = std::thread::Builder::new().name("model-list".to_owned()).spawn(move || {
        shipped_catalog();
        read();
    });
    if let Err(error) = started {
        eprintln!("aiden: the shipped model list is read later: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::catalog::{
        CatalogProvider, lookup_catalog_model_info, parse_model_catalog, resolve_provider_runtime_limits,
    };

    fn load_text(text: &[u8]) -> (Arc<ModelCatalog>, usize) {
        let folder = aiden_testkit::TempRoot::new();
        let path = folder.path().join(FILE);
        std::fs::write(&path, text).unwrap();
        counted(path)
    }

    fn counted(path: PathBuf) -> (Arc<ModelCatalog>, usize) {
        let reports = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&reports);
        let catalog = load(&path, move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        (catalog, reports.load(Ordering::SeqCst))
    }

    #[test]
    fn a_missing_or_damaged_file_gives_an_empty_list_and_one_report() {
        let (catalog, reports) = counted(PathBuf::from("/nowhere/model-capabilities.json"));
        assert!(catalog.is_empty());
        assert_eq!(reports, 1);
        let folder = aiden_testkit::TempRoot::new();
        assert!(counted(folder.path().to_path_buf()).0.is_empty(), "a folder is no list");
        for damaged in [&b"{\"openai\":{\"models\":"[..], b"[]", b"", b"\xff\xfe", br#"{"openai":{"models":{"a":{}}}}"#]
        {
            let (catalog, reports) = load_text(damaged);
            assert!(catalog.is_empty());
            assert_eq!(reports, 1);
        }
        assert_eq!(load_text(br#"{"openai":{"models":{"a":{"name":"A"}}}}"#).1, 0);
    }

    #[test]
    fn the_shipped_list_answers_like_the_whole_file() {
        let whole = aiden_json::parse(&aiden_testkit::repo_file("resources/model-capabilities.json")).unwrap();
        let whole = parse_model_catalog(&whole).unwrap();
        let shipped = shipped_catalog();
        assert_eq!(shipped.len(), whole.len());
        let bytes = shipped.packed_bytes().unwrap();
        assert!(bytes < 4 * 1024 * 1024, "the list takes {bytes} bytes");
        for (provider_id, provider) in whole.iter() {
            let source = CatalogProvider::new(provider_id, "https://example.com");
            for model_id in provider.get("models").and_then(Value::as_object).unwrap().keys() {
                assert_eq!(
                    lookup_catalog_model_info(&shipped, provider_id, model_id),
                    lookup_catalog_model_info(&whole, provider_id, model_id),
                    "{provider_id}/{model_id}"
                );
                assert_eq!(
                    resolve_provider_runtime_limits(&shipped, &source, model_id, None),
                    resolve_provider_runtime_limits(&whole, &source, model_id, None),
                    "{provider_id}/{model_id}"
                );
            }
        }
    }

    #[test]
    fn the_file_beside_the_program_comes_first() {
        let root = aiden_testkit::TempRoot::new();
        let program = root.path().join("Aiden.app/Contents/MacOS");
        let resources = root.path().join("Aiden.app/Contents/Resources");
        std::fs::create_dir_all(&program).unwrap();
        std::fs::create_dir_all(&resources).unwrap();
        assert_eq!(installed_file(&program), None);
        std::fs::write(resources.join(FILE), "{}").unwrap();
        assert_eq!(
            installed_file(&program).unwrap().canonicalize().unwrap(),
            resources.join(FILE).canonicalize().unwrap()
        );
        let server = root.path().join("server");
        std::fs::create_dir_all(server.join("resources")).unwrap();
        std::fs::write(server.join("resources").join(FILE), "{}").unwrap();
        assert_eq!(installed_file(&server), Some(server.join("resources").join(FILE)));
    }
}
