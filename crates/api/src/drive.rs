//! Drives, members and storage sessions.
//!
//! These are plain data types with public fields: providers build them as
//! well as clients. New optional fields arrive with a minor version of this
//! crate, as the API's versioning rules allow.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::{Credential, DriveId, MemberId, Role, Timestamp};

/// The body of `POST /v1/drives`. It has no fields in v1.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDriveRequest {}

/// A drive as the provider describes it to one caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveRecord {
    /// The drive ID.
    pub id: DriveId,
    /// Where the drive's objects live.
    pub storage: StorageLocation,
    /// Size limit and use. `None` when the provider sets no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<Quota>,
    /// The caller's own membership.
    pub member: Member,
}

/// Where a drive's objects live on the storage API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageLocation {
    /// Base URL of the storage API.
    pub endpoint: String,
    /// The S3 bucket.
    pub bucket: String,
    /// Key prefix of every object in the drive: empty, or ending with `/`.
    pub prefix: String,
    /// The SigV4 signing region.
    pub region: String,
}

/// A drive's size limit and current use, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    /// Bytes the drive may hold.
    pub bytes: u64,
    /// Bytes it holds now. May lag by a few minutes.
    pub used: u64,
}

/// The body of `GET /v1/drives`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveList {
    /// The account's drives, in creation order.
    pub drives: Vec<DriveRecord>,
}

/// One member of a drive, as the provider knows it: no name, only an ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The member's random ID.
    pub id: MemberId,
    /// What the member may do.
    pub role: Role,
    /// When the member's access ends. `None` means never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

/// The body of `POST /v1/drives/{drive}/members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateMemberRequest {
    /// The new member's role.
    pub role: Role,
    /// When access ends; must be in the future. `None` means never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

/// The answer to `POST /v1/drives/{drive}/members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedMember {
    /// The new member.
    pub member: Member,
    /// The new member's credential. The provider returns it only once.
    pub credential: Credential,
}

/// A change to an expiry: keep it, remove it, or set it.
///
/// It has no encoding of its own. It is encoded only as the
/// [`UpdateMemberRequest::expires_at`] field, where [`Self::Keep`] leaves the
/// key out, so it can't be written as `null`:
///
/// ```compile_fail,E0277
/// let bytes = slashfs_api::cbor::to_vec(&slashfs_api::ExpiryChange::Keep);
/// ```
///
/// ```compile_fail,E0277
/// let change: slashfs_api::ExpiryChange = slashfs_api::cbor::from_slice(&[0xf6])?;
/// # Ok::<(), slashfs_api::cbor::DecodeError>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExpiryChange {
    /// Leave the expiry as it is. Encoded by leaving the key out.
    #[default]
    Keep,
    /// Remove the expiry. Encoded as `null`.
    Clear,
    /// Set a new expiry, which must be in the future.
    Set(Timestamp),
}

impl ExpiryChange {
    const fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }
}

mod expiry_change_field {
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::ExpiryChange;
    use crate::ids::Timestamp;

    pub(super) fn serialize<S: Serializer>(
        change: &ExpiryChange,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match change {
            ExpiryChange::Keep => Err(S::Error::custom(
                "an unchanged expiry is encoded by leaving the key out",
            )),
            ExpiryChange::Clear => serializer.serialize_none(),
            ExpiryChange::Set(time) => serializer.serialize_some(time),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ExpiryChange, D::Error> {
        Ok(Option::<Timestamp>::deserialize(deserializer)?
            .map_or(ExpiryChange::Clear, ExpiryChange::Set))
    }
}

/// The body of `PATCH /v1/drives/{drive}/members/{member}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMemberRequest {
    /// The new role. `None` leaves it as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    /// The expiry change: an absent key keeps it, `null` removes it, and a
    /// time sets it.
    #[serde(
        default,
        skip_serializing_if = "ExpiryChange::is_keep",
        with = "expiry_change_field"
    )]
    pub expires_at: ExpiryChange,
}

/// The body of `POST /v1/drives/{drive}/session`. It has no fields in v1.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRequest {}

/// Short-lived storage keys for the caller's role, scoped to the drive's prefix.
///
/// `Debug` output hides the secret parts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionKeys {
    /// SigV4 access key ID.
    pub access_key_id: String,
    /// SigV4 secret key.
    pub secret_access_key: String,
    /// Sent as `X-Amz-Security-Token` when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    /// When the keys stop working.
    pub expires_at: Timestamp,
}

impl fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionKeys")
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"<redacted>")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor;
    use crate::testing::diag;

    #[test]
    fn member_without_expiry_leaves_the_key_out() {
        let member = Member {
            id: MemberId::new("m1").expect("valid"),
            role: Role::Viewer,
            expires_at: None,
        };
        let expected = diag(r#"{"id": "m1", "role": "viewer"}"#);

        assert_eq!(cbor::to_vec(&member).expect("encodes"), expected);
    }

    #[test]
    fn update_member_request_encodes_keep_clear_and_set_as_absent_null_and_a_time() {
        let cases = [
            (ExpiryChange::Keep, diag("{}")),
            (ExpiryChange::Clear, diag(r#"{"expires_at": null}"#)),
            (
                ExpiryChange::Set(Timestamp::from_secs(100)),
                diag(r#"{"expires_at": 100}"#),
            ),
        ];

        for (expires_at, bytes) in cases {
            let request = UpdateMemberRequest {
                role: None,
                expires_at,
            };
            assert_eq!(cbor::to_vec(&request).expect("encodes"), bytes);
            assert_eq!(
                cbor::from_slice::<UpdateMemberRequest>(&bytes).expect("decodes"),
                request
            );
        }
    }

    #[test]
    fn session_keys_hide_secrets_in_debug_output() {
        let keys = SessionKeys {
            access_key_id: "AKID".into(),
            secret_access_key: "very-secret".into(),
            session_token: Some("token-secret".into()),
            expires_at: Timestamp::from_secs(1),
        };

        let shown = format!("{keys:?}");

        assert!(shown.contains("AKID"));
        assert!(!shown.contains("very-secret"));
        assert!(!shown.contains("token-secret"));
    }
}
