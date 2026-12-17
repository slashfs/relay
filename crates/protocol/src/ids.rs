//! Identifiers, roles, times and session tokens shared by every part of the protocol.

use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The longest drive or member ID the protocol allows.
pub const MAX_ID_LEN: usize = 64;

/// An ID that breaks the rules for drive and member IDs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid ID {value:?}: use 1 to 64 characters from A-Z a-z 0-9 _ -")]
pub struct InvalidId {
    value: String,
}

fn check_id(value: &str) -> Result<(), InvalidId> {
    let ok = !value.is_empty()
        && value.len() <= MAX_ID_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(InvalidId {
            value: value.chars().take(MAX_ID_LEN + 1).collect(),
        })
    }
}

macro_rules! opaque_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Checks `value` against the ID rules: 1 to 64 characters from
            /// `A-Z a-z 0-9 _ -`.
            ///
            /// # Errors
            ///
            /// Returns [`InvalidId`] if `value` breaks the rules.
            pub fn new(value: impl Into<String>) -> Result<Self, InvalidId> {
                let value = value.into();
                check_id(&value)?;
                Ok(Self(value))
            }

            /// The ID as text. It is always safe to put in a URL path.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidId;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl FromStr for $name {
            type Err = InvalidId;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::new(s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

opaque_id!(
    /// A drive's ID, chosen by the relay.
    DriveId
);

opaque_id!(
    /// A member's random, opaque ID, chosen by the relay.
    MemberId
);

/// A per-drive sequence number, assigned by the relay to each accepted entry.
///
/// Sequence numbers start at 1 and only order delivery; they may have gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(NonZeroU64);

impl Seq {
    /// The first sequence number of every drive.
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    /// Wraps `value`, or returns `None` for 0, which is never a sequence number.
    #[must_use]
    pub const fn new(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// The number itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// The sequence number after this one, or `None` at `u64::MAX`.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Seq {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<NonZeroU64>().map(Self)
    }
}

/// A point in time, in whole seconds since the Unix epoch (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(u64);

impl Timestamp {
    /// Wraps a number of seconds since the Unix epoch.
    #[must_use]
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs)
    }

    /// Seconds since the Unix epoch.
    #[must_use]
    pub const fn as_secs(self) -> u64 {
        self.0
    }

    /// The current time, rounded down to a whole second.
    #[must_use]
    pub fn now() -> Self {
        Self::from(SystemTime::now())
    }

    /// This time plus `duration`, rounded down to a whole second, saturating at
    /// the largest representable time.
    #[must_use]
    pub fn saturating_add(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(duration.as_secs()))
    }
}

impl From<SystemTime> for Timestamp {
    /// Times before the Unix epoch become the epoch itself.
    fn from(time: SystemTime) -> Self {
        Self(
            time.duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
        )
    }
}

impl From<Timestamp> for SystemTime {
    fn from(time: Timestamp) -> Self {
        UNIX_EPOCH + Duration::from_secs(time.0)
    }
}

/// What a member may do in a drive.
///
/// The set is fixed for protocol v1, so matching on it exhaustively is safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Reads and writes, manages members, deletes for good.
    Owner,
    /// Reads and writes.
    Editor,
    /// Reads.
    Viewer,
}

impl Role {
    /// Whether this role may post `log` entries and put blobs.
    #[must_use]
    pub const fn can_write(self) -> bool {
        matches!(self, Self::Owner | Self::Editor)
    }

    /// Whether this role may manage members, post `membership` entries and
    /// delete for good.
    #[must_use]
    pub const fn is_owner(self) -> bool {
        matches!(self, Self::Owner)
    }

    /// The role's name on the wire: `owner`, `editor` or `viewer`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Viewer => "viewer",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A role name that isn't `owner`, `editor` or `viewer`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown role {0:?}: use owner, editor or viewer")]
pub struct InvalidRole(String);

impl FromStr for Role {
    type Err = InvalidRole;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Self::Owner),
            "editor" => Ok(Self::Editor),
            "viewer" => Ok(Self::Viewer),
            other => Err(InvalidRole(other.chars().take(32).collect())),
        }
    }
}

/// A session token, sent as `Authorization: Bearer` on every call on a drive.
///
/// Its `Debug` output is redacted, so it can't leak into logs by accident.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionToken(String);

impl SessionToken {
    /// Wraps a session token string.
    #[must_use]
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    /// The secret itself. Don't log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor;
    use crate::testing::diag;

    #[test]
    fn ids_accept_url_safe_text_up_to_64_characters() {
        assert!(DriveId::new("d_01-AZaz09").is_ok());
        assert!(MemberId::new("m".repeat(64)).is_ok());
    }

    #[test]
    fn ids_reject_empty_long_and_unsafe_text() {
        assert!(DriveId::new("").is_err());
        assert!(DriveId::new("m".repeat(65)).is_err());
        assert!(DriveId::new("../etc").is_err());
        assert!(MemberId::new("a b").is_err());
        assert!(MemberId::new("é").is_err());
    }

    #[test]
    fn ids_are_checked_when_decoded() {
        let bytes = diag(r#""a/b""#);

        assert!(cbor::from_slice::<DriveId>(&bytes).is_err());
    }

    #[test]
    fn roles_encode_as_lowercase_text() {
        let expected = diag(r#""editor""#);

        assert_eq!(cbor::to_vec(&Role::Editor).expect("encodes"), expected);
    }

    #[test]
    fn sequence_number_zero_is_rejected() {
        assert_eq!(Seq::new(0), None);
        assert!(cbor::from_slice::<Seq>(&diag("0")).is_err());
        assert_eq!(cbor::from_slice::<Seq>(&diag("42")).ok(), Seq::new(42));
    }

    #[test]
    fn session_tokens_are_redacted_in_debug_output() {
        let token = SessionToken::new("st-very-secret");

        assert!(!format!("{token:?}").contains("secret"));
    }
}
