//! Main-frame load completion state machine (`main/services/browser/navigation-load.ts`).

/// Chromium `ERR_ABORTED`.
pub const ERR_ABORTED: i32 = -3;
/// Chromium `ERR_FAILED`.
pub const ERR_FAILED: i32 = -2;

/// Structured main-frame load error matching Electron's `loadURL` rejection shape.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.message())]
pub struct BrowserLoadError {
    /// Chromium net error code (`errno`).
    pub errno: i32,
    /// Chromium error name (`code`, e.g. `ERR_ABORTED`, `ERR_FAILED`).
    pub code: String,
    /// Full URL.
    pub url: String,
    /// URL truncated to 2048 chars for display.
    pub truncated_url: String,
    /// Optional native rejection message (when `loadURL` rejected before any navigation started).
    pub native_message: Option<String>,
}

impl BrowserLoadError {
    /// Construct a standard Chromium load error.
    pub fn new(error_code: i32, error_description: impl Into<String>, url: impl Into<String>) -> Self {
        let code = error_description.into();
        let url = url.into();
        let truncated_url: String = url.chars().take(2048).collect();
        Self { errno: error_code, code, url, truncated_url, native_message: None }
    }

    /// `error.message`: Electron's own rejection text, or `<description> (<code>) loading '<url>'`
    /// with the URL cut to 2048 characters.
    pub fn message(&self) -> String {
        match &self.native_message {
            Some(message) => message.clone(),
            None => format!("{} ({}) loading '{}'", self.code, self.errno, self.truncated_url),
        }
    }

    /// Construct a native pre-navigation rejection error.
    pub fn native(message: impl Into<String>, url: impl Into<String>) -> Self {
        let msg = message.into();
        let url = url.into();
        let truncated_url: String = url.chars().take(2048).collect();
        Self { errno: ERR_FAILED, code: msg.clone(), url, truncated_url, native_message: Some(msg) }
    }
}

/// Lifecycle events emitted by a browser page during navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserLoadEvent {
    /// `did-start-navigation`.
    DidStartNavigation { url: String, is_same_document: bool, is_main_frame: bool },
    /// `did-navigate`.
    DidNavigate,
    /// `did-navigate-in-page`.
    DidNavigateInPage,
    /// `did-fail-load`.
    DidFailLoad { error_code: i32, error_description: String, validated_url: String, is_main_frame: bool },
    /// `did-finish-load`.
    DidFinishLoad,
    /// `did-stop-loading`.
    DidStopLoading,
    /// `destroyed`.
    Destroyed,
    /// Native `loadURL` promise rejected.
    NativeReject(String),
}

/// Pure state machine tracking one `loadBrowserUrl(contents, url)` call.
#[derive(Debug, Clone)]
pub struct BrowserLoadTracker {
    url: String,
    replaced_loading: bool,
    settled: Option<Result<(), BrowserLoadError>>,
    started: bool,
    same_document: bool,
    committed: bool,
    failure: Option<BrowserLoadError>,
    held_failure: Option<BrowserLoadError>,
    held_native: Option<BrowserLoadError>,
}

impl BrowserLoadTracker {
    /// Start tracking a programmatic load to `url`.
    pub fn new(url: impl Into<String>, is_loading_main_frame: bool) -> Self {
        Self {
            url: url.into(),
            replaced_loading: is_loading_main_frame,
            settled: None,
            started: false,
            same_document: false,
            committed: false,
            failure: None,
            held_failure: None,
            held_native: None,
        }
    }

    /// Current settled outcome, if any.
    pub fn outcome(&self) -> Option<&Result<(), BrowserLoadError>> {
        self.settled.as_ref()
    }

    fn holding(&self) -> bool {
        self.replaced_loading && !self.started
    }

    fn settle(&mut self, result: Result<(), BrowserLoadError>) {
        if self.settled.is_none() {
            self.settled = Some(result);
        }
    }

    fn finish(&mut self) {
        let res = match self.failure.take() {
            Some(err) => Err(err),
            None => Ok(()),
        };
        self.settle(res);
    }

    /// Feed the next page event and return `Some(result)` when this load settles.
    pub fn on_event(&mut self, event: BrowserLoadEvent) -> Option<Result<(), BrowserLoadError>> {
        if self.settled.is_some() {
            return self.settled.clone();
        }
        match event {
            BrowserLoadEvent::DidStartNavigation { url, is_same_document, is_main_frame } => {
                if !is_main_frame {
                    return None;
                }
                if !self.started {
                    self.started = true;
                    self.same_document = is_same_document;
                    self.held_failure = None;
                    self.held_native = None;
                } else if !is_same_document {
                    self.settle(Err(BrowserLoadError::new(ERR_ABORTED, "ERR_ABORTED", url)));
                }
            }
            BrowserLoadEvent::DidNavigate => {
                if self.started && !self.same_document {
                    self.committed = true;
                }
            }
            BrowserLoadEvent::DidNavigateInPage => {
                if self.started && self.same_document {
                    self.finish();
                }
            }
            BrowserLoadEvent::DidFailLoad { error_code, error_description, validated_url, is_main_frame } => {
                if !is_main_frame {
                    return None;
                }
                if self.holding() {
                    if self.held_failure.is_none() {
                        self.held_failure = Some(BrowserLoadError::new(error_code, error_description, validated_url));
                    }
                    return None;
                }
                if self.started && !self.same_document && !self.committed && error_code == ERR_ABORTED {
                    return None;
                }
                if self.failure.is_none() {
                    self.failure = Some(BrowserLoadError::new(error_code, error_description, validated_url));
                }
                if !self.started {
                    self.finish();
                }
            }
            BrowserLoadEvent::DidFinishLoad => {
                if self.holding() {
                    return None;
                }
                if self.started && !self.same_document && !self.committed && self.failure.is_none() {
                    return None;
                }
                self.finish();
            }
            BrowserLoadEvent::DidStopLoading | BrowserLoadEvent::Destroyed => {
                if self.holding()
                    && self.held_failure.is_none()
                    && let Some(native) = self.held_native.take()
                {
                    self.settle(Err(native));
                    return self.settled.clone();
                }
                if self.holding() && self.failure.is_none() {
                    self.failure = self.held_failure.take();
                }
                if self.failure.is_none() {
                    self.failure = Some(BrowserLoadError::new(ERR_FAILED, "ERR_FAILED", self.url.clone()));
                }
                self.finish();
            }
            BrowserLoadEvent::NativeReject(message) => {
                if self.started {
                    return None;
                }
                let err = BrowserLoadError::native(message, self.url.clone());
                if self.replaced_loading {
                    if self.held_native.is_none() {
                        self.held_native = Some(err);
                    }
                } else {
                    self.settle(Err(err));
                }
            }
        }
        self.settled.clone()
    }
}
