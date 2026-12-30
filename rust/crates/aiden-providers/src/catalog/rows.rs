//! The rows of a models.dev catalog and the lookups by model id.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use aiden_json::{Object, Value};
use aiden_provider_prefs::helpers::model_id_leaf;

/// A parsed models.dev catalog (`Record<providerId, RawProvider>`), key order kept. It never
/// changes, so copies share the rows and each catalog is indexed once.
#[derive(Clone, Default)]
pub struct ModelCatalog(Arc<Rows>);

#[derive(Default)]
struct Rows {
    providers: Object,
    index: OnceLock<CatalogIndex>,
}

/// Where a model is: its provider's place in the catalog, then its own in that provider.
type Place = (usize, usize);

/// `ModelIdIndex`: the first row of each lowercased id, and of each id's last part.
#[derive(Default)]
struct ModelIdIndex {
    exact: HashMap<String, Place>,
    leaf: HashMap<String, Place>,
}

impl ModelIdIndex {
    fn add(&mut self, id: &str, place: Place) {
        self.exact.entry(id.to_lowercase()).or_insert(place);
        self.leaf.entry(model_id_leaf(id)).or_insert(place);
    }

    /// An exact (case-insensitive) id match wins over a leaf match.
    fn find(&self, model_id: &str) -> Option<Place> {
        self.exact.get(&model_id.to_lowercase()).or_else(|| self.leaf.get(&model_id_leaf(model_id))).copied()
    }
}

#[derive(Default)]
struct CatalogIndex {
    all: ModelIdIndex,
    by_provider: HashMap<String, ModelIdIndex>,
}

fn models_of(provider: &Value) -> Option<&Object> {
    provider.get("models").and_then(Value::as_object)
}

impl ModelCatalog {
    /// An empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    fn index(&self) -> &CatalogIndex {
        self.0.index.get_or_init(|| {
            let mut index = CatalogIndex::default();
            for (at, (id, provider)) in self.iter().enumerate() {
                let own = index.by_provider.entry(id.clone()).or_default();
                for (row, model_id) in models_of(provider).into_iter().flat_map(Object::keys).enumerate() {
                    own.add(model_id, (at, row));
                    index.all.add(model_id, (at, row));
                }
            }
            index
        })
    }

    /// Builds the index now, on this thread, so that no later lookup has to.
    pub(crate) fn prepare(&self) {
        self.index();
    }

    fn at(&self, (provider, row): Place) -> Option<&Value> {
        models_of(self.values().nth(provider)?)?.values().nth(row)
    }

    /// `findRawInProvider`: the row of a model in one of the catalog's providers.
    pub(crate) fn find_in(&self, provider_id: &str, model_id: &str) -> Option<&Value> {
        self.at(self.index().by_provider.get(provider_id)?.find(model_id)?)
    }

    /// The first row of a model, whichever provider has it.
    pub(crate) fn find_anywhere(&self, model_id: &str) -> Option<&Value> {
        self.at(self.index().all.find(model_id)?)
    }
}

impl Deref for ModelCatalog {
    type Target = Object;

    fn deref(&self) -> &Object {
        &self.0.providers
    }
}

impl From<Object> for ModelCatalog {
    fn from(providers: Object) -> Self {
        Self(Arc::new(Rows { providers, index: OnceLock::new() }))
    }
}

impl PartialEq for ModelCatalog {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || **self == **other
    }
}

impl std::fmt::Debug for ModelCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ModelCatalog").field(&self.0.providers).finish()
    }
}
