//! `main/services/media-limit-persistence.ts`: `<userData>/media-limits.json`, the learned route
//! media limits. The file holds provider and model ids with numbers, stays on this machine and is
//! written owner-only. Electron reads and writes the same document.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::{Object, Value};

use super::limits::{MediaLimitPersistence, MediaRoute, RouteMediaBound};

/// The file name in the profile directory.
pub const MEDIA_LIMITS_FILE: &str = "media-limits.json";
const MAX_BYTES: u64 = 256 * 1024;
const MAX_ROUTES: usize = 256;

fn document(routes: Vec<Value>) -> Value {
    aiden_json::json!({ "version": 1, "routes": Value::Array(routes) })
}

/// An absent limit is `Ok(None)`; one that is not a positive whole number spoils its route.
fn positive_int(value: Option<&Value>) -> Result<Option<usize>, ()> {
    const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
    let Some(value) = value else { return Ok(None) };
    let number = value.as_i64().filter(|n| (1..=MAX_SAFE_INTEGER).contains(n)).ok_or(())?;
    usize::try_from(number).map(Some).map_err(|_| ())
}

fn parse_route(value: &Value) -> Option<RouteMediaBound> {
    let raw = value.as_object()?;
    let id = |key: &str| raw.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
    let base_url = match raw.get("baseUrl") {
        None => String::new(),
        Some(value) => value.as_str()?.to_owned(),
    };
    let max_images = positive_int(raw.get("maxImages")).ok()?;
    let max_bytes = positive_int(raw.get("maxBytes")).ok()?;
    if max_images.is_none() && max_bytes.is_none() {
        return None;
    }
    let allow_drop_all_bytes = match raw.get("allowDropAllBytes") {
        None => false,
        Some(value) => value.as_bool()?,
    };
    Some(RouteMediaBound {
        route: MediaRoute { provider: id("provider")?, model: id("model")?, base_url },
        max_images,
        max_bytes,
        allow_drop_all_bytes,
        updated_at: raw.get("updatedAt").and_then(Value::as_f64).filter(|at| at.is_finite()).unwrap_or(0.0),
    })
}

fn route_value(bound: &RouteMediaBound) -> Value {
    let mut out = Object::new();
    out.insert("provider", bound.route.provider.as_str().into());
    out.insert("model", bound.route.model.as_str().into());
    if !bound.route.base_url.is_empty() {
        out.insert("baseUrl", bound.route.base_url.as_str().into());
    }
    if let Some(max_images) = bound.max_images {
        out.insert("maxImages", max_images.into());
    }
    if let Some(max_bytes) = bound.max_bytes {
        out.insert("maxBytes", max_bytes.into());
    }
    if bound.allow_drop_all_bytes {
        out.insert("allowDropAllBytes", true.into());
    }
    out.insert("updatedAt", bound.updated_at.into());
    Value::Object(out)
}

fn parse_routes(value: &Value) -> Vec<RouteMediaBound> {
    if value.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    value
        .get("routes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(parse_route)
        .filter(|bound| seen.insert(bound.route.key()))
        .take(MAX_ROUTES)
        .collect()
}

/// `createMediaLimitPersistence`: the learned limits in one profile directory.
pub struct MediaLimitFile(DataStore<Value>);

impl MediaLimitFile {
    /// The file in `user_data`. Nothing is read yet.
    pub fn new(user_data: &Path) -> Self {
        Self(DataStore::at(
            MEDIA_LIMITS_FILE,
            document(Vec::new()),
            user_data,
            DataStoreOptions {
                max_bytes: Some(MAX_BYTES),
                file_mode: Some(0o600),
                compact: true,
                normalize: Some(Arc::new(|value: &Value| {
                    document(parse_routes(value).iter().map(route_value).collect())
                })),
                is_safe: Some(Arc::new(|value: &Value| value.get("routes").is_some_and(Value::is_array))),
                ..DataStoreOptions::default()
            },
        ))
    }
}

impl MediaLimitPersistence for MediaLimitFile {
    fn load(&self) -> Result<Vec<RouteMediaBound>, String> {
        self.0.load().map(|value| parse_routes(&value)).map_err(|error| error.to_string())
    }

    fn save(&self, routes: &[RouteMediaBound]) -> Result<(), String> {
        let newest = &routes[routes.len().saturating_sub(MAX_ROUTES)..];
        let next = document(newest.iter().map(route_value).collect());
        self.0
            .mutate(|draft| {
                *draft = next;
                Ok(())
            })
            .map_err(|error| error.to_string())
    }
}

/// Reads the profile's learned media limits into the process-wide store and saves later ones
/// there. An app calls it once at start, before any generation.
pub fn attach_profile_media_limits(user_data: &Path) {
    super::limits::default_media_limit_store().attach_persistence(Arc::new(MediaLimitFile::new(user_data)));
}
