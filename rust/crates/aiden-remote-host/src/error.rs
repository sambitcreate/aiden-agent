//! `AidenRemoteServiceError` and the host's plain errors.

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;

/// `AidenRemoteServiceError`: a wire error with its HTTP status.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceError {
    /// Wire code.
    pub code: ErrorCode,
    /// Person-facing message.
    pub message: String,
    /// HTTP status.
    pub status: u16,
    /// Whether the client may retry.
    pub retryable: bool,
    /// Optional `details` object (TS key order).
    pub details: Option<Object>,
}

impl ServiceError {
    /// `new AidenRemoteServiceError(code, message, status)`.
    pub fn new(code: ErrorCode, message: impl Into<String>, status: u16) -> Self {
        Self { code, message: message.into(), status, retryable: false, details: None }
    }

    /// Marks the error retryable.
    #[must_use]
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// Adds one `details` field.
    #[must_use]
    pub fn detail(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.details.get_or_insert_with(Object::new).insert(key, value.into());
        self
    }
}

/// Every host failure: a wire error or a plain message (`new Error(message)`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum HostError {
    /// `AidenRemoteServiceError`.
    #[error("{}", .0.message)]
    Service(ServiceError),
    /// A plain `Error` whose message the TS tests match.
    #[error("{0}")]
    Message(String),
}

impl HostError {
    /// A plain message error.
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// A wire error.
    pub fn service(code: ErrorCode, message: impl Into<String>, status: u16) -> Self {
        Self::Service(ServiceError::new(code, message, status))
    }

    /// The wire code, when this is a service error.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Service(error) => Some(error.code),
            Self::Message(_) => None,
        }
    }

    /// `asAidenRemoteServiceError`.
    pub fn as_service_error(&self) -> ServiceError {
        match self {
            Self::Service(error) => error.clone(),
            Self::Message(_) => {
                ServiceError::new(ErrorCode::InternalError, "Aiden could not complete this remote request.", 500)
            }
        }
    }
}

impl From<ServiceError> for HostError {
    fn from(error: ServiceError) -> Self {
        Self::Service(error)
    }
}

/// Result alias.
pub type HostResult<T> = Result<T, HostError>;
