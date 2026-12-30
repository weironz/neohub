use thiserror::Error;

pub type Result<T> = std::result::Result<T, NeoHubError>;

#[derive(Debug, Error)]
pub enum NeoHubError {
    #[error("bad request: {0}")]
    BadRequest(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("range not satisfiable (total size {total_size})")]
    RangeNotSatisfiable { total_size: u64 },

    #[error("unprocessable entity: {0}")]
    Unprocessable(String),

    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),

    #[error("rate limited: {0}")]
    RateLimited(String),

    #[error("upstream error: {0}")]
    Upstream(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("database error: {0}")]
    Database(String),

    #[error("integrity mismatch: {0}")]
    Integrity(String),

    #[error("internal error: {0}")]
    Internal(String),
}

impl NeoHubError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::BadRequest(_) | Self::Integrity(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) | Self::QuotaExceeded(_) => 403,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::RangeNotSatisfiable { .. } => 416,
            Self::Unprocessable(_) => 422,
            Self::RateLimited(_) => 429,
            Self::Upstream(_) => 502,
            Self::Storage(_) | Self::Database(_) | Self::Internal(_) => 500,
        }
    }

    pub fn to_hf_json(&self) -> serde_json::Value {
        serde_json::json!({ "error": self.to_string() })
    }
}
