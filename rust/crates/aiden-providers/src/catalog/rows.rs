//! The rows of a models.dev catalog and the lookups by model id.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::{Deref, Range};
use std::sync::{Arc, OnceLock};

use aiden_json::{Object, Value};
use aiden_provider_prefs::helpers::model_id_leaf;

/// A parsed models.dev catalog (`Record<providerId, RawProvider>`), key order kept. It never
/// changes, so copies share the rows and each catalog is indexed once.
#[derive(Clone, Default)]
pub struct ModelCatalog(Arc<Rows>);

#[derive(Default)]
struct Rows {
    /// With their models, unless those are in `packed`.
    providers: Object,
    packed: Option<PackedRows>,
    index: OnceLock<CatalogIndex>,
}

/// The models of a long list as JSON text, read again whenever one is looked up. As values they take ten
/// times the room, for thousands of models of which a person uses a few.
#[derive(PartialEq)]
struct PackedRows {
    text: String,
    /// Where each model of each provider is in `text`.
    places: Vec<Vec<Range<u32>>>,
}

/// The only entry of a row that [`pack_row`] packed.
const PACKED: &str = "";

/// The text of a row, to put in its place before the rest of the list is read.
pub(crate) fn pack_row(row: &Value) -> Object {
    let mut packed = Object::new();
    packed.insert(PACKED, Value::from(aiden_json::to_string(row)));
    packed.shrink_to_fit();
    packed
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

impl CatalogIndex {
    fn add(&mut self, at: usize, id: &str, provider: &Value) {
        let own = self.by_provider.entry(id.to_owned()).or_default();
        for (row, model_id) in models_of(provider).into_iter().flat_map(Object::keys).enumerate() {
            own.add(model_id, (at, row));
            self.all.add(model_id, (at, row));
        }
    }
}

fn models_of(provider: &Value) -> Option<&Object> {
    provider.get("models").and_then(Value::as_object)
}

pub(super) fn is_packed(row: &Value) -> bool {
    row.get(PACKED).is_some()
}

/// Appends what [`pack_row`] made of a row, and returns where it is.
fn put(text: &mut String, row: &Value) -> Range<u32> {
    let place = |at: usize| u32::try_from(at).unwrap_or(u32::MAX);
    let start = place(text.len());
    text.push_str(row.get(PACKED).and_then(Value::as_str).unwrap_or_default());
    start..place(text.len())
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
                index.add(at, id, provider);
            }
            index
        })
    }

    /// A list whose rows [`pack_row`] packed, with its index. Its [`Deref`] names the providers only.
    pub(crate) fn from_packed(mut providers: Object) -> Self {
        let mut index = CatalogIndex::default();
        let mut packed = PackedRows { text: String::new(), places: Vec::with_capacity(providers.len()) };
        for (at, (id, provider)) in providers.iter().enumerate() {
            index.add(at, id, provider);
            let rows = models_of(provider).into_iter().flat_map(Object::values);
            packed.places.push(rows.map(|row| put(&mut packed.text, row)).collect());
        }
        packed.text.shrink_to_fit();
        for (_, provider) in providers.iter_mut() {
            *provider = Value::Object(Object::new());
        }
        Self(Arc::new(Rows { providers, packed: Some(packed), index: OnceLock::from(index) }))
    }

    fn at(&self, (provider, row): Place) -> Option<Cow<'_, Value>> {
        let Some(packed) = &self.0.packed else {
            return models_of(self.values().nth(provider)?)?.values().nth(row).map(Cow::Borrowed);
        };
        let place = packed.places.get(provider)?.get(row)?;
        let text = packed.text.get(place.start as usize..place.end as usize)?;
        aiden_json::parse(text).ok().map(Cow::Owned)
    }

    /// How much room the rows of a packed list take.
    #[cfg(test)]
    pub(crate) fn packed_bytes(&self) -> Option<usize> {
        self.0.packed.as_ref().map(|packed| packed.text.capacity())
    }

    /// `findRawInProvider`: the row of a model in one of the catalog's providers.
    pub(crate) fn find_in(&self, provider_id: &str, model_id: &str) -> Option<Cow<'_, Value>> {
        self.at(self.index().by_provider.get(provider_id)?.find(model_id)?)
    }

    /// The first row of a model, whichever provider has it.
    pub(crate) fn find_anywhere(&self, model_id: &str) -> Option<Cow<'_, Value>> {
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
        Self(Arc::new(Rows { providers, ..Rows::default() }))
    }
}

impl PartialEq for ModelCatalog {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || (**self == **other && self.0.packed == other.0.packed)
    }
}

impl std::fmt::Debug for ModelCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ModelCatalog").field(&self.0.providers).finish()
    }
}
