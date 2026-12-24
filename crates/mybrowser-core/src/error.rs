//! Error type shared by the core, server and CLI.

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    Engine(String),
    #[error("{0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn status(&self) -> u16 {
        match self {
            Error::BadRequest(_) => 400,
            Error::Unauthorized(_) => 401,
            Error::Forbidden(_) => 403,
            Error::NotFound(_) => 404,
            Error::Conflict(_) => 409,
            Error::Timeout(_) => 504,
            Error::Engine(_) | Error::Internal(_) => 500,
        }
    }
}

impl From<camoufox_core::error::CamoufoxError> for Error {
    fn from(value: camoufox_core::error::CamoufoxError) -> Self {
        match value {
            camoufox_core::error::CamoufoxError::CamoufoxNotInstalled(msg) => Error::Engine(msg),
            other => Error::Engine(other.to_string()),
        }
    }
}

impl From<camoufox_juggler::JugglerError> for Error {
    fn from(value: camoufox_juggler::JugglerError) -> Self {
        use camoufox_juggler::JugglerError as J;
        match value {
            J::Timeout { operation, .. } => Error::Timeout(format!("{operation} timed out")),
            J::Evaluation { message, .. } => {
                Error::BadRequest(format!("evaluation failed: {message}"))
            }
            J::Command {
                method, message, ..
            } => {
                let lower = message.to_ascii_lowercase();
                if lower.contains("unknown ref")
                    || lower.contains("invalid")
                    || lower.contains("not supported")
                {
                    Error::BadRequest(format!("{method}: {message}"))
                } else if lower.contains("not found") {
                    Error::NotFound(format!("{method}: {message}"))
                } else {
                    Error::Internal(format!("{method}: {message}"))
                }
            }
            other => Error::Internal(other.to_string()),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Error::Internal(value.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Error::Internal(value.to_string())
    }
}

impl From<url::ParseError> for Error {
    fn from(value: url::ParseError) -> Self {
        Error::BadRequest(format!("invalid URL: {value}"))
    }
}

impl From<regex::Error> for Error {
    fn from(value: regex::Error) -> Self {
        Error::Internal(format!("invalid regex: {value}"))
    }
}

impl From<String> for Error {
    fn from(value: String) -> Self {
        Error::Internal(value)
    }
}

impl From<&str> for Error {
    fn from(value: &str) -> Self {
        Error::Internal(value.to_string())
    }
}
