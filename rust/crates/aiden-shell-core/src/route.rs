//! Routes: the path parser, studio capability resolution and retired-route redirects
//! (TS `renderer/main/router.tsx` paths, `renderer/main/studio-capability-route.tsx`).

pub use aiden_keymap::{StudioFeature, is_studio_path, studio_feature_for_path};

use crate::capabilities::AppCapabilities;

/// A parsed app route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// `/`: the chat home (new chat).
    Home,
    /// `/chat/:chatId`.
    Chat {
        /// The chat id (decoded).
        chat_id: String,
    },
    /// `/settings` with an optional `?section=`.
    Settings {
        /// The requested section.
        section: Option<String>,
    },
    /// A studio root or nested studio path.
    Studio {
        /// Which studio.
        feature: StudioFeature,
        /// The full pathname.
        pathname: String,
    },
    /// A retired surface (`/design`, `/design/:projectId`): redirects home.
    Retired,
    /// Anything else ("Route not found").
    NotFound {
        /// The pathname.
        pathname: String,
    },
}

/// Decode a `%XX`-escaped path segment; `None` for malformed escapes or invalid UTF-8.
#[must_use]
pub fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Percent-encode as `encodeURIComponent` does.
#[must_use]
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn query_param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then(|| decode_uri_component(&value.replace('+', " ")).unwrap_or_default())
    })
}

impl Route {
    /// Parse a location (`pathname[?search][#hash]`).
    #[must_use]
    pub fn parse(location: &str) -> Self {
        let without_hash = location.split('#').next().unwrap_or_default();
        let (pathname, query) = without_hash.split_once('?').unwrap_or((without_hash, ""));
        let pathname = if pathname.len() > 1 { pathname.trim_end_matches('/') } else { pathname };
        let pathname = if pathname.is_empty() { "/" } else { pathname };
        if pathname == "/" {
            return Self::Home;
        }
        if pathname == "/settings" {
            return Self::Settings { section: query_param(query, "section").filter(|s| !s.is_empty()) };
        }
        if pathname == "/design"
            || pathname.strip_prefix("/design/").is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
        {
            return Self::Retired;
        }
        if let Some(feature) = studio_feature_for_path(pathname) {
            return Self::Studio { feature, pathname: pathname.to_owned() };
        }
        if let Some(rest) = pathname.strip_prefix("/chat/")
            && !rest.is_empty()
            && !rest.contains('/')
            && let Some(chat_id) = decode_uri_component(rest)
        {
            return Self::Chat { chat_id };
        }
        Self::NotFound { pathname: pathname.to_owned() }
    }

    /// The canonical path of this route.
    #[must_use]
    pub fn path(&self) -> String {
        match self {
            Self::Home | Self::Retired => "/".to_owned(),
            Self::Chat { chat_id } => format!("/chat/{}", encode_uri_component(chat_id)),
            Self::Settings { section: None } => "/settings".to_owned(),
            Self::Settings { section: Some(section) } => format!("/settings?section={}", encode_uri_component(section)),
            Self::Studio { pathname, .. } | Self::NotFound { pathname } => pathname.clone(),
        }
    }
}

/// The outcome of resolving a location against capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoute {
    /// The route that renders.
    pub route: Route,
    /// Set when the location was replaced (a redirect with `replace: true`).
    pub redirected_from: Option<String>,
}

/// Resolve a location: a retired path, or a studio whose capability is off, lands on the chat
/// home with a replacing redirect (TS `redirectRetiredRoute`, `StudioCapabilityRoute`).
#[must_use]
pub fn resolve_route(location: &str, capabilities: &AppCapabilities) -> ResolvedRoute {
    let route = Route::parse(location);
    let redirect = match &route {
        Route::Retired => true,
        Route::Studio { feature, .. } => !capabilities.studio(*feature),
        _ => false,
    };
    if redirect {
        ResolvedRoute { route: Route::Home, redirected_from: Some(location.to_owned()) }
    } else {
        ResolvedRoute { route, redirected_from: None }
    }
}
