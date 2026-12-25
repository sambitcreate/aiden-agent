//! Which context a profile's cookie commands reach.

use cef::{CefString, ImplRequestContext, RequestContext};
use serde_json::Value;

use super::EngineManager;

/// Whether `context` keeps what it holds in a folder.
pub(super) fn is_on_disk(context: &RequestContext) -> bool {
    !CefString::from(&context.cache_path()).to_string().is_empty()
}

impl EngineManager {
    /// The context of the profile a cookie command names, ready for it: the one its pages use, also
    /// when no page was opened yet. `None` is the app's own store (`default`). A context made without
    /// the partition would keep a saved profile's cookies in memory only, so it is asked for.
    pub(super) fn cookie_context(&mut self, params: &Value) -> Result<Option<RequestContext>, String> {
        let text = |name: &str| params.get(name).and_then(Value::as_str);
        let (profile_id, partition) = (text("profileId").unwrap_or("default"), text("partition"));
        if partition.is_none() && !matches!(profile_id, "" | "default") {
            return Err("missing partition".to_owned());
        }
        let Some(context) = self.context_for_partition(profile_id, partition) else { return Ok(None) };
        crate::cookies::ready(&context)?;
        Ok(Some(context))
    }
}
