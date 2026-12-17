//! Drives and the caller's membership in them.
//!
//! These are plain data types with public fields: relays build them as
//! well as clients. New optional fields arrive with a minor version of this
//! crate, as the protocol's versioning rules allow.

use serde::{Deserialize, Serialize};

use crate::ids::{DriveId, MemberId, Role, Timestamp};

/// The body of `POST /v1/drives`. It has no fields in v1.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDriveRequest {}

/// A drive as the relay describes it to one caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveRecord {
    /// The drive ID.
    pub id: DriveId,
    /// Size limit and use. `None` when the relay sets no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<Quota>,
    /// The caller's own membership.
    pub member: Member,
}

/// A drive's size limit and current use, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    /// Bytes the drive may hold.
    pub bytes: u64,
    /// Bytes it holds now. May lag by a few minutes.
    pub used: u64,
}

/// One member of a drive, as the relay knows it: no name, only an ID.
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
    fn drive_records_decode_from_the_documented_shape_and_ignore_unknown_keys() {
        let bytes =
            diag(r#"{"id": "d1", "member": {"id": "m1", "role": "owner"}, "future_field": 1}"#);

        let record: DriveRecord = cbor::from_slice(&bytes).expect("valid record");

        assert_eq!(record.id.as_str(), "d1");
        assert_eq!(record.quota, None);
        assert_eq!(record.member.role, Role::Owner);
    }
}
