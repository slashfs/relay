//! CBOR encoding and decoding of protocol bodies.

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The media type of every protocol body except the discovery document.
pub const MEDIA_TYPE: &str = "application/cbor";

/// A body this crate can't decode: bad CBOR, the wrong shape, or a broken
/// rule of the protocol.
#[derive(Debug, thiserror::Error)]
#[error("{reason}")]
pub struct DecodeError {
    reason: String,
    #[source]
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl DecodeError {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            source: None,
        }
    }

    pub(crate) fn with_source(
        reason: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            reason: reason.into(),
            source: Some(Box::new(source)),
        }
    }
}

/// A value that can't be encoded as CBOR.
#[derive(Debug, thiserror::Error)]
#[error("cannot encode CBOR body")]
pub struct EncodeError {
    #[source]
    source: ciborium::ser::Error<std::io::Error>,
}

/// Encodes `value` as one CBOR item.
///
/// # Errors
///
/// Returns [`EncodeError`] if `value`'s `Serialize` implementation fails.
/// The types in this crate never fail.
pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).map_err(|source| EncodeError { source })?;
    Ok(out)
}

/// Decodes exactly one CBOR item from `bytes`.
///
/// Keys the type doesn't know are ignored, as the relay protocol's versioning
/// rules require.
///
/// # Errors
///
/// Returns [`DecodeError`] if `bytes` isn't one well-formed CBOR item of the
/// expected shape, or if bytes follow the item.
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut reader = bytes;
    let value = ciborium::from_reader(&mut reader)
        .map_err(|err| DecodeError::with_source("invalid CBOR body", err))?;
    if !reader.is_empty() {
        return Err(DecodeError::new(format!(
            "{} trailing bytes after the CBOR item",
            reader.len()
        )));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::diag;
    use std::collections::BTreeMap;

    #[test]
    fn decoding_rejects_trailing_bytes() {
        let bytes = [diag(r#"{"a": 1}"#), diag("0")].concat();

        let result = from_slice::<BTreeMap<String, u64>>(&bytes);

        assert!(result.is_err());
    }

    #[test]
    fn decoding_reads_one_complete_item() {
        let bytes = diag(r#"{"a": 1}"#);

        let value: BTreeMap<String, u64> = from_slice(&bytes).expect("valid CBOR");

        assert_eq!(value.get("a"), Some(&1));
    }

    #[test]
    fn decoding_rejects_truncated_input() {
        let bytes = diag(r#""abcde""#);

        assert!(from_slice::<String>(&bytes[..3]).is_err());
    }
}
