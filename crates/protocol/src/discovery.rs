//! The discovery document at `/.well-known/slashfs-relay`.

use serde::{Deserialize, Serialize};

/// The path of the discovery document, relative to the relay's base URL.
pub const DISCOVERY_PATH: &str = ".well-known/slashfs-relay";

/// The protocol version this crate speaks.
pub const API_VERSION: &str = "v1";

/// Smallest `max_entry_bytes` a relay may advertise.
pub const MIN_MAX_ENTRY_BYTES: u64 = 1024 * 1024;
/// Smallest `max_batch` a relay may advertise.
pub const MIN_MAX_BATCH: u64 = 64;
/// Smallest `max_page` a relay may advertise.
pub const MIN_MAX_PAGE: u64 = 100;

/// What a relay says about itself. JSON, served without a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    /// Protocol versions the relay serves, such as `"v1"`.
    pub api: Vec<String>,
    /// A display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Request size and paging limits.
    pub limits: Limits,
}

impl Discovery {
    /// Whether the relay serves the protocol version this crate speaks.
    #[must_use]
    pub fn supports_v1(&self) -> bool {
        self.api.iter().any(|version| version == API_VERSION)
    }
}

/// Request size and paging limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Largest entry body accepted, in bytes.
    pub max_entry_bytes: u64,
    /// Most entries in one post.
    pub max_batch: u64,
    /// Most entries in one page.
    pub max_page: u64,
}

impl Limits {
    /// Whether every limit is at or above the minimum the protocol requires.
    #[must_use]
    pub const fn meets_minimums(&self) -> bool {
        self.max_entry_bytes >= MIN_MAX_ENTRY_BYTES
            && self.max_batch >= MIN_MAX_BATCH
            && self.max_page >= MIN_MAX_PAGE
    }
}

impl Default for Limits {
    /// The minimum limits the protocol allows.
    fn default() -> Self {
        Self {
            max_entry_bytes: MIN_MAX_ENTRY_BYTES,
            max_batch: MIN_MAX_BATCH,
            max_page: MIN_MAX_PAGE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_example_and_ignores_unknown_keys() {
        let json = r#"{
            "api": ["v1", "v2"],
            "name": "Home NAS",
            "limits": { "max_entry_bytes": 1048576, "max_batch": 256, "max_page": 1000 },
            "future_field": { "anything": 1 }
        }"#;

        let doc: Discovery = serde_json::from_str(json).expect("valid document");

        assert!(doc.supports_v1());
        assert_eq!(doc.name.as_deref(), Some("Home NAS"));
        assert_eq!(
            doc.limits,
            Limits {
                max_entry_bytes: 1_048_576,
                max_batch: 256,
                max_page: 1000
            }
        );
        assert!(doc.limits.meets_minimums());
    }

    #[test]
    fn a_document_without_a_name_or_v1_still_parses() {
        let json = r#"{ "api": ["v2"], "limits":
            { "max_entry_bytes": 1048576, "max_batch": 64, "max_page": 100 } }"#;

        let doc: Discovery = serde_json::from_str(json).expect("valid document");

        assert_eq!(doc.name, None);
        assert!(!doc.supports_v1());
    }

    #[test]
    fn limits_below_any_minimum_fail_the_check() {
        let low = [
            Limits {
                max_entry_bytes: MIN_MAX_ENTRY_BYTES - 1,
                ..Limits::default()
            },
            Limits {
                max_batch: MIN_MAX_BATCH - 1,
                ..Limits::default()
            },
            Limits {
                max_page: MIN_MAX_PAGE - 1,
                ..Limits::default()
            },
        ];

        for limits in low {
            assert!(!limits.meets_minimums(), "{limits:?}");
        }
        assert!(Limits::default().meets_minimums());
    }

    #[test]
    fn encodes_without_an_auth_field() {
        let doc = Discovery {
            api: vec![API_VERSION.into()],
            name: None,
            limits: Limits::default(),
        };

        let json = serde_json::to_value(&doc).expect("encodes");

        assert_eq!(
            json,
            serde_json::json!({
                "api": ["v1"],
                "limits": { "max_entry_bytes": 1_048_576, "max_batch": 64, "max_page": 100 }
            })
        );
    }
}
