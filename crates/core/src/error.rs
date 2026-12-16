use thiserror::Error;

pub use nitrogen_types::FailureKind;
use crate::types::RouteFailure;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("network error: {0}")]
    Network(String),
    #[error("{provider} timed out: {message}")]
    Timeout { provider: String, message: String },
    #[error("{provider} is busy: {message}")]
    Busy {
        provider: String,
        message: String,
        retry_after_secs: Option<u64>,
    },
    #[error("{provider} rate-limited this machine: {message}")]
    RateLimited {
        provider: String,
        message: String,
        retry_after_secs: Option<u64>,
    },
    #[error("model not available: {0}")]
    ModelUnavailable(String),
    #[error("anonymous access refused by {0}")]
    Auth(String),
    #[error("{provider}: {message}")]
    Provider { provider: String, message: String },
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("cancelled")]
    Cancelled,
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("Hugging Face: {0}")]
    HuggingFace(String),
    #[error("local engine: {0}")]
    Local(String),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("data error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
}

impl CoreError {
    pub fn kind(&self) -> FailureKind {
        match self {
            CoreError::Network(_) => FailureKind::Network,
            CoreError::Timeout { .. } => FailureKind::Timeout,
            CoreError::Busy { .. } => FailureKind::Busy,
            CoreError::RateLimited { .. } => FailureKind::RateLimited,
            CoreError::ModelUnavailable(_) => FailureKind::ModelNotFound,
            CoreError::Auth(_) => FailureKind::Auth,
            CoreError::Provider { .. } => FailureKind::ProviderError,
            CoreError::Unsupported(_) => FailureKind::Unsupported,
            CoreError::Cancelled => FailureKind::Cancelled,
            CoreError::InvalidInput(_) => FailureKind::InvalidInput,
            CoreError::HuggingFace(_) => FailureKind::Network,
            CoreError::Local(_) => FailureKind::Local,
            CoreError::Io(_) | CoreError::Json(_) | CoreError::Http(_) => FailureKind::ProviderError,
        }
    }

    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            CoreError::Busy { retry_after_secs, .. } | CoreError::RateLimited { retry_after_secs, .. } => {
                *retry_after_secs
            }
            _ => None,
        }
    }

    pub fn failure(&self, provider: &str, provider_name: &str, model: Option<&str>) -> RouteFailure {
        RouteFailure {
            provider: provider.to_string(),
            provider_name: provider_name.to_string(),
            model: model.map(str::to_string),
            kind: self.kind(),
            message: self.to_string(),
            retry_after_secs: self.retry_after_secs(),
        }
    }
}
