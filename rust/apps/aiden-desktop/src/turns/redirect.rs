//! The tests' stand-in for a provider's address.

use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};

/// Sends requests for one loopback origin to another (the e2e fixture's
/// `AIDEN_E2E_LMSTUDIO_REDIRECT_ORIGIN`): the profile keeps the original URL while the requests
/// reach the test's fake provider. Only tests set one; the app never does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginRedirect {
    /// `http://127.0.0.1:1234`. [`EVERY_PROVIDER`](Self::EVERY_PROVIDER) is each `https` address.
    pub from: String,
    /// The fake provider's origin.
    pub to: String,
}

impl OriginRedirect {
    /// The `from` of a redirect that sends each `https://host/path` to `/host/path`.
    pub const EVERY_PROVIDER: &str = "https://";

    /// `url` with `from` replaced by `to` when it starts with `from`.
    pub fn apply(&self, url: &str) -> String {
        match url.strip_prefix(&self.from) {
            Some(rest) if self.from == Self::EVERY_PROVIDER => format!("{}/{rest}", self.to),
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", self.to),
            _ => url.to_owned(),
        }
    }
}

/// [`HttpFetch`] through an [`OriginRedirect`].
pub struct RedirectFetch<F> {
    /// The transport.
    pub inner: F,
    /// The redirect, if any.
    pub redirect: Option<OriginRedirect>,
}

impl<F: HttpFetch> HttpFetch for RedirectFetch<F> {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        match &self.redirect {
            Some(redirect) => {
                let mut request = request.clone();
                request.url = redirect.apply(&request.url);
                self.inner.fetch(&request)
            }
            None => self.inner.fetch(request),
        }
    }
}
