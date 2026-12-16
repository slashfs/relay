//! The sync API's error body and this crate's error type.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cbor::{DecodeError, EncodeError};

/// A machine-readable error code from the sync API.
///
/// New codes may appear within API v1; act on [`ApiError::status`] for
/// [`ErrorCode::Other`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum ErrorCode {
    /// 400: malformed request.
    BadRequest,
    /// 401: no credential, or one the provider doesn't recognise.
    Unauthenticated,
    /// 401: the member's access expired.
    CredentialExpired,
    /// 401: the member was revoked.
    CredentialRevoked,
    /// 403: the caller's role doesn't allow this.
    Forbidden,
    /// 404: no such drive, member or entry, or not visible to this credential.
    NotFound,
    /// 409: conflicts with the drive's state.
    Conflict,
    /// 413: over a limit in the discovery document.
    TooLarge,
    /// 429: too many requests.
    RateLimited,
    /// 500: the provider failed.
    Internal,
    /// 503: the provider is temporarily unavailable.
    Unavailable,
    /// 507: the drive is over its quota.
    QuotaExceeded,
    /// A code this crate doesn't know.
    Other(String),
}

impl ErrorCode {
    /// The code's name on the wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::BadRequest => "bad_request",
            Self::Unauthenticated => "unauthenticated",
            Self::CredentialExpired => "credential_expired",
            Self::CredentialRevoked => "credential_revoked",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::TooLarge => "too_large",
            Self::RateLimited => "rate_limited",
            Self::Internal => "internal",
            Self::Unavailable => "unavailable",
            Self::QuotaExceeded => "quota_exceeded",
            Self::Other(other) => other,
        }
    }

    /// The HTTP status this code is sent with, or `None` for [`Self::Other`].
    #[must_use]
    pub const fn status(&self) -> Option<u16> {
        Some(match self {
            Self::BadRequest => 400,
            Self::Unauthenticated | Self::CredentialExpired | Self::CredentialRevoked => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Conflict => 409,
            Self::TooLarge => 413,
            Self::RateLimited => 429,
            Self::Internal => 500,
            Self::Unavailable => 503,
            Self::QuotaExceeded => 507,
            Self::Other(_) => return None,
        })
    }
}

impl From<String> for ErrorCode {
    fn from(value: String) -> Self {
        match value.as_str() {
            "bad_request" => Self::BadRequest,
            "unauthenticated" => Self::Unauthenticated,
            "credential_expired" => Self::CredentialExpired,
            "credential_revoked" => Self::CredentialRevoked,
            "forbidden" => Self::Forbidden,
            "not_found" => Self::NotFound,
            "conflict" => Self::Conflict,
            "too_large" => Self::TooLarge,
            "rate_limited" => Self::RateLimited,
            "internal" => Self::Internal,
            "unavailable" => Self::Unavailable,
            "quota_exceeded" => Self::QuotaExceeded,
            _ => Self::Other(value),
        }
    }
}

impl From<ErrorCode> for String {
    fn from(code: ErrorCode) -> Self {
        match code {
            ErrorCode::Other(other) => other,
            known => known.as_str().to_owned(),
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The CBOR body of every sync API error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// The machine-readable code.
    pub code: ErrorCode,
    /// A human-readable explanation, for logs.
    pub message: String,
}

/// An error answer from the sync API.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("provider answered {status}: {}", self.describe())]
pub struct ApiError {
    /// The HTTP status.
    pub status: u16,
    /// The code from the body, or `None` when the body wasn't a CBOR error.
    pub code: Option<ErrorCode>,
    /// The message from the body, if any.
    pub message: Option<String>,
    /// How long the provider asked the client to wait, from `Retry-After`.
    pub retry_after: Option<Duration>,
}

impl ApiError {
    fn describe(&self) -> String {
        match (&self.code, &self.message) {
            (Some(code), Some(message)) => format!("{code}: {message}"),
            (Some(code), None) => code.to_string(),
            (None, _) => "no error code".to_owned(),
        }
    }

    /// Whether repeating the request later may succeed: 429, 5xx except 507.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(self.status, 429 | 500..=506 | 508..=599)
    }
}

/// A storage API failure, by what the caller can do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StorageErrorKind {
    /// No object under that key.
    NotFound,
    /// An object already exists under that key; objects are write-once.
    AlreadyExists,
    /// The storage keys don't allow this, or were revoked.
    Denied,
    /// The requested range starts past the end of the object.
    InvalidRange,
    /// Anything else, including network failures.
    Other,
}

impl fmt::Display for StorageErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "no such object",
            Self::AlreadyExists => "the object already exists",
            Self::Denied => "access denied",
            Self::InvalidRange => "the range starts past the end",
            Self::Other => "storage failure",
        })
    }
}

/// A storage API operation, for error reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Operation {
    /// Setting up the S3 client.
    Setup,
    /// `PutObject` or a multipart upload.
    Put,
    /// `GetObject`, whole or by range.
    Get,
    /// `HeadObject`.
    Head,
    /// `ListObjectsV2`.
    List,
    /// `DeleteObject`.
    Delete,
    /// `AbortMultipartUpload`.
    Abort,
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Setup => "setup",
            Self::Put => "put",
            Self::Get => "get",
            Self::Head => "head",
            Self::List => "list",
            Self::Delete => "delete",
            Self::Abort => "abort",
        })
    }
}

/// Everything that can go wrong talking to a provider.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The provider answered the sync API with an error.
    #[error(transparent)]
    Api(#[from] ApiError),
    /// The provider couldn't be reached, or the connection broke.
    #[error("cannot reach the provider")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The provider sent a body this crate can't decode.
    #[error("invalid answer from the provider")]
    Decode(#[from] DecodeError),
    /// A request body couldn't be encoded.
    #[error("invalid request")]
    Encode(#[from] EncodeError),
    /// The provider doesn't serve API v1.
    #[error("the provider doesn't serve API v1 (it serves {offered:?})")]
    UnsupportedVersion {
        /// The versions it does serve.
        offered: Vec<String>,
    },
    /// A URL from the provider is unusable, such as plain HTTP to a remote host.
    #[error(transparent)]
    InvalidUrl(#[from] crate::url::InvalidUrl),
    /// A storage API operation failed.
    #[error("storage {operation} of {key:?} failed: {kind}")]
    Storage {
        /// What failed, by what the caller can do about it.
        kind: StorageErrorKind,
        /// The S3 operation.
        operation: Operation,
        /// The object key, relative to the drive's prefix.
        key: String,
        /// The underlying error.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl Error {
    /// The sync API error code, if this is an [`Error::Api`] with one.
    #[must_use]
    pub fn code(&self) -> Option<&ErrorCode> {
        match self {
            Self::Api(api) => api.code.as_ref(),
            _ => None,
        }
    }

    /// The storage failure kind, if this is an [`Error::Storage`].
    #[must_use]
    pub fn storage_kind(&self) -> Option<StorageErrorKind> {
        match self {
            Self::Storage { kind, .. } => Some(*kind),
            _ => None,
        }
    }

    /// Whether repeating the operation later may succeed.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Api(api) => api.is_retryable(),
            Self::Transport(_) => true,
            Self::Storage { kind, .. } => matches!(kind, StorageErrorKind::Other),
            Self::Decode(_)
            | Self::Encode(_)
            | Self::UnsupportedVersion { .. }
            | Self::InvalidUrl(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor;
    use crate::testing::diag;

    #[test]
    fn error_bodies_decode_from_the_documented_shape() {
        let bytes = diag(r#"{"code": "forbidden", "message": "no"}"#);

        let body: ErrorBody = cbor::from_slice(&bytes).expect("valid body");

        assert_eq!(body.code, ErrorCode::Forbidden);
        assert_eq!(body.message, "no");
        assert_eq!(cbor::to_vec(&body).expect("encodes"), bytes);
    }

    #[test]
    fn every_known_code_round_trips_through_its_name() {
        let codes = [
            ("bad_request", 400),
            ("unauthenticated", 401),
            ("credential_expired", 401),
            ("credential_revoked", 401),
            ("forbidden", 403),
            ("not_found", 404),
            ("conflict", 409),
            ("too_large", 413),
            ("rate_limited", 429),
            ("internal", 500),
            ("unavailable", 503),
            ("quota_exceeded", 507),
        ];

        for (name, status) in codes {
            let code = ErrorCode::from(name.to_owned());
            assert!(!matches!(code, ErrorCode::Other(_)), "{name} is known");
            assert_eq!(code.as_str(), name);
            assert_eq!(code.status(), Some(status), "{name}");
        }
        assert_eq!(
            ErrorCode::from("teapot".to_owned()),
            ErrorCode::Other("teapot".into())
        );
    }

    #[test]
    fn rate_limits_and_outages_are_retryable_but_quota_is_not() {
        let api = |status| ApiError {
            status,
            code: None,
            message: None,
            retry_after: None,
        };

        assert!(api(429).is_retryable());
        assert!(api(503).is_retryable());
        assert!(!api(507).is_retryable());
        assert!(!api(403).is_retryable());
    }
}
