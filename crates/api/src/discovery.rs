//! The discovery document at `/.well-known/slashfs-provider`.

use serde::{Deserialize, Serialize};

/// The path of the discovery document, relative to the provider's base URL.
pub const DISCOVERY_PATH: &str = ".well-known/slashfs-provider";

/// The API version this crate speaks.
pub const API_VERSION: &str = "v1";

/// Smallest `max_entry_bytes` a provider may advertise.
pub const MIN_MAX_ENTRY_BYTES: u64 = 1024 * 1024;
/// Smallest `max_batch` a provider may advertise.
pub const MIN_MAX_BATCH: u64 = 64;
/// Smallest `max_page` a provider may advertise.
pub const MIN_MAX_PAGE: u64 = 100;

/// What a provider says about itself. JSON, served without a credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    /// API versions the provider serves, such as `"v1"`.
    pub api: Vec<String>,
    /// A display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// How owners sign in.
    pub auth: AuthMethods,
    /// Request size and paging limits.
    pub limits: Limits,
}

impl Discovery {
    /// Whether the provider serves the API version this crate speaks.
    #[must_use]
    pub fn supports_v1(&self) -> bool {
        self.api.iter().any(|version| version == API_VERSION)
    }
}

/// Sign-in methods for owners. Members never sign in; they use tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMethods {
    /// OAuth 2.0 sign-in, if offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuth>,
    /// Whether owners can sign in with an API key.
    #[serde(default)]
    pub api_key: bool,
}

/// OAuth 2.0 sign-in details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuth {
    /// The issuer URL; its RFC 8414 metadata lives under
    /// `/.well-known/oauth-authorization-server`.
    pub issuer: String,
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
    /// Whether every limit is at or above the minimum the API requires.
    #[must_use]
    pub const fn meets_minimums(&self) -> bool {
        self.max_entry_bytes >= MIN_MAX_ENTRY_BYTES
            && self.max_batch >= MIN_MAX_BATCH
            && self.max_page >= MIN_MAX_PAGE
    }
}

impl Default for Limits {
    /// The minimum limits the API allows.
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
            "auth": { "oauth": { "issuer": "https://fs.example.com" }, "api_key": true },
            "limits": { "max_entry_bytes": 1048576, "max_batch": 256, "max_page": 1000 },
            "future_field": { "anything": 1 }
        }"#;

        let doc: Discovery = serde_json::from_str(json).expect("valid document");

        assert!(doc.supports_v1());
        assert_eq!(doc.name.as_deref(), Some("Home NAS"));
        assert_eq!(
            doc.auth.oauth.map(|o| o.issuer).as_deref(),
            Some("https://fs.example.com")
        );
        assert!(doc.auth.api_key);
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
    fn api_key_defaults_to_false_and_oauth_to_absent() {
        let json = r#"{ "api": ["v2"], "auth": {}, "limits":
            { "max_entry_bytes": 10, "max_batch": 1, "max_page": 1 } }"#;

        let doc: Discovery = serde_json::from_str(json).expect("valid document");

        assert!(!doc.supports_v1());
        assert!(!doc.auth.api_key);
        assert!(doc.auth.oauth.is_none());
        assert!(!doc.limits.meets_minimums());
    }
}
