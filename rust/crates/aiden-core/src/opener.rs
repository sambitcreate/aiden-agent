//! The opener seam: every external open (a link in the browser, reveal in Finder) goes through an
//! [`Opener`], so tests and proof runs record the request instead of opening anything
//! (opencode-rune `harness-log` pattern, tests.md 3.2).

use std::path::PathBuf;
use std::sync::Mutex;

/// Something the app asks the OS to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRequest {
    /// Open a URL in the default browser.
    Url(String),
    /// Open a file or folder with its default app.
    Path(PathBuf),
    /// Reveal a file or folder in the file manager.
    Reveal(PathBuf),
}

/// Opens things outside the app.
pub trait Opener: Send + Sync {
    /// Open `request`. Errors carry a short human-readable reason.
    fn open(&self, request: OpenRequest) -> Result<(), String>;

    /// Where a failure goes that [`Self::open`] could not wait for.
    fn on_late_failure(&self, _report: Box<dyn Fn(String) + Send + Sync>) {}
}

/// An opener that records requests and opens nothing.
#[derive(Debug, Default)]
pub struct RecordingOpener {
    requests: Mutex<Vec<OpenRequest>>,
}

impl RecordingOpener {
    /// A new, empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every request recorded so far, in order.
    pub fn requests(&self) -> Vec<OpenRequest> {
        match self.requests.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl Opener for RecordingOpener {
    fn open(&self, request: OpenRequest) -> Result<(), String> {
        match self.requests.lock() {
            Ok(mut guard) => guard.push(request),
            Err(poisoned) => poisoned.into_inner().push(request),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_opener_records_in_order() {
        let opener = RecordingOpener::new();
        opener.open(OpenRequest::Url("https://example.com".into())).unwrap();
        opener.open(OpenRequest::Reveal("/tmp".into())).unwrap();
        assert_eq!(
            opener.requests(),
            vec![OpenRequest::Url("https://example.com".into()), OpenRequest::Reveal("/tmp".into())]
        );
    }
}
