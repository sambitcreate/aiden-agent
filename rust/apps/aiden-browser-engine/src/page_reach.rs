//! What a page may load.

use std::sync::Arc;

use serde_json::Value;

/// A page's reach: the whole web, or, for a page Aiden drew itself, only its own document and the
/// origins a connector's app declared.
#[derive(Debug, Clone, Default)]
pub struct PageReach {
    /// The page was drawn by Aiden: no navigation, and no request but the ones in [`Self::may_load`].
    pub offline_only: bool,
    /// The origins it may still load from.
    allowed_origins: Arc<[String]>,
}

impl PageReach {
    /// Only the page's own document.
    pub fn offline() -> Self {
        Self { offline_only: true, ..Self::default() }
    }

    /// A `create_page` request's `offlineOnly` and `allowedOrigins`.
    pub fn from_params(params: &Value) -> Self {
        let origins = params.get("allowedOrigins").and_then(Value::as_array).into_iter().flatten();
        Self {
            offline_only: params.get("offlineOnly").and_then(Value::as_bool).unwrap_or(false),
            allowed_origins: origins.filter_map(|origin| origin.as_str().map(str::to_owned)).collect(),
        }
    }

    /// Whether an offline page may load `url`.
    pub fn may_load(&self, url: &str) -> bool {
        let lower = url.to_ascii_lowercase();
        ["data:", "about:", "blob:"].iter().any(|scheme| lower.starts_with(scheme))
            || origin_admits(&self.allowed_origins, url)
    }
}

/// Whether a page that may load only from `origins` (`https://host[:port]`, where the host may
/// start with `*.`) may load `url`.
fn origin_admits(origins: &[String], url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    // An address with a name or password in it is never what an app declared.
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let split = |text: &str| match text.split_once(':') {
        Some((host, port)) => (host.to_owned(), port.to_owned()),
        None => (text.to_owned(), "443".to_owned()),
    };
    let (host, port) = split(&authority);
    origins.iter().any(|origin| {
        let Some((allowed_scheme, allowed)) = origin.split_once("://") else { return false };
        let (allowed_host, allowed_port) = split(&allowed.to_ascii_lowercase());
        let same_host = match allowed_host.strip_prefix("*.") {
            Some(parent) => host.strip_suffix(parent).is_some_and(|sub| sub.len() > 1 && sub.ends_with('.')),
            None => host == allowed_host,
        };
        scheme.eq_ignore_ascii_case(allowed_scheme) && same_host && port == allowed_port
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_page_loads_only_from_the_origins_it_declared() {
        let origins = ["https://api.example.org".to_owned(), "https://*.example.net:8443".to_owned()];
        for admitted in
            ["https://api.example.org/v1?q=1", "HTTPS://API.example.org:443", "https://a.b.example.net:8443/x"]
        {
            assert!(origin_admits(&origins, admitted), "{admitted}");
        }
        for refused in [
            "http://api.example.org/",
            "https://api.example.org:444/",
            "https://api.example.org.evil.test/",
            "https://evil.test\\.api.example.org/",
            "https://api.example.org@evil.test/",
            "https://example.net:8443/",
            "https://badexample.net:8443/",
            "https://a.example.net/",
            "file:///etc/passwd",
        ] {
            assert!(!origin_admits(&origins, refused), "{refused}");
        }
        let page = PageReach::from_params(&serde_json::json!({ "offlineOnly": true, "allowedOrigins": origins }));
        assert!(page.offline_only && page.may_load("https://api.example.org/") && page.may_load("BLOB:null/1"));
        assert!(!page.may_load("https://example.org/") && !page.may_load("file:///etc/passwd"));
        assert!(!PageReach::default().may_load("https://api.example.org/"));
    }
}
