//! Entries: the encrypted, signed records that carry file and member changes.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::{MemberId, Seq};

/// What an entry carries. The provider needs it to enforce roles.
///
/// New kinds may appear within API v1. Clients skip [`EntryKind::Other`];
/// providers refuse it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum EntryKind {
    /// One file change. Accepted from editors and owners.
    Log,
    /// One member change. Accepted from owners only.
    Membership,
    /// A kind this crate doesn't know.
    Other(String),
}

impl EntryKind {
    /// The kind's name on the wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Log => "log",
            Self::Membership => "membership",
            Self::Other(other) => other,
        }
    }
}

impl From<String> for EntryKind {
    fn from(value: String) -> Self {
        match value.as_str() {
            "log" => Self::Log,
            "membership" => Self::Membership,
            _ => Self::Other(value),
        }
    }
}

impl From<EntryKind> for String {
    fn from(kind: EntryKind) -> Self {
        match kind {
            EntryKind::Other(other) => other,
            known => known.as_str().to_owned(),
        }
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An entry as a client posts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewEntry {
    /// `log` or `membership`.
    pub kind: EntryKind,
    /// Ciphertext. The provider stores it byte for byte.
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
}

impl NewEntry {
    /// A `log` entry with the given body.
    #[must_use]
    pub fn log(body: impl Into<Vec<u8>>) -> Self {
        Self {
            kind: EntryKind::Log,
            body: body.into(),
        }
    }

    /// A `membership` entry with the given body.
    #[must_use]
    pub fn membership(body: impl Into<Vec<u8>>) -> Self {
        Self {
            kind: EntryKind::Membership,
            body: body.into(),
        }
    }
}

/// An entry as the provider stored it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The sequence number the provider gave it.
    pub seq: Seq,
    /// `log` or `membership`.
    pub kind: EntryKind,
    /// The member that posted it, as recorded by the provider.
    pub member: MemberId,
    /// Ciphertext, unchanged.
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
}

/// The body of `POST /v1/drives/{drive}/entries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostEntriesRequest {
    /// 1 to `max_batch` entries, stored all or nothing.
    pub entries: Vec<NewEntry>,
}

/// The answer to `POST /v1/drives/{drive}/entries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostEntriesResponse {
    /// The sequence number of each entry, in request order.
    pub seqs: Vec<Seq>,
}

/// Which entries `GET /v1/drives/{drive}/entries` should return.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryQuery {
    /// Only entries after this sequence number. `None` starts at the beginning.
    pub after: Option<Seq>,
    /// Only entries of this kind. `None` returns every kind.
    pub kind: Option<EntryKind>,
    /// At most this many entries. `None` uses the provider's `max_page`.
    pub limit: Option<u64>,
}

impl EntryQuery {
    /// Every entry after `after`.
    #[must_use]
    pub fn after(after: Option<Seq>) -> Self {
        Self {
            after,
            ..Self::default()
        }
    }

    /// The URL query string for this query, without the leading `?`.
    #[must_use]
    pub fn to_query_string(&self) -> String {
        let mut query = format!("after={}", self.after.map_or(0, Seq::get));
        if let Some(kind) = &self.kind {
            query.push_str("&kind=");
            query.extend(url::form_urlencoded::byte_serialize(
                kind.as_str().as_bytes(),
            ));
        }
        if let Some(limit) = self.limit {
            query.push_str("&limit=");
            query.push_str(&limit.to_string());
        }
        query
    }
}

/// One page of `GET /v1/drives/{drive}/entries`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryPage {
    /// Matching entries in increasing sequence order.
    pub entries: Vec<Entry>,
    /// When present, there may be more: ask again with `after` set to this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Seq>,
}

/// The data of a `durable` push event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Durable {
    /// Every entry up to this sequence number is durably stored.
    pub through: Seq,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor;
    use crate::testing::diag;

    #[test]
    fn entries_decode_from_the_documented_envelope() {
        let bytes =
            diag(r#"{"seq": 7, "kind": "log", "member": "m1", "body": h'0102', "extra": 0}"#);

        let entry: Entry = cbor::from_slice(&bytes).expect("valid entry");

        assert_eq!(entry.seq.get(), 7);
        assert_eq!(entry.kind, EntryKind::Log);
        assert_eq!(entry.member.as_str(), "m1");
        assert_eq!(entry.body, [1, 2]);
    }

    #[test]
    fn bodies_encode_as_byte_strings() {
        let entry = NewEntry::membership([0xff]);
        let expected = diag(r#"{"kind": "membership", "body": h'ff'}"#);

        assert_eq!(cbor::to_vec(&entry).expect("encodes"), expected);
    }

    #[test]
    fn unknown_kinds_survive_a_round_trip() {
        let entry = NewEntry {
            kind: EntryKind::from("future".to_owned()),
            body: vec![],
        };

        let decoded: NewEntry =
            cbor::from_slice(&cbor::to_vec(&entry).expect("encodes")).expect("decodes");

        assert_eq!(decoded.kind, EntryKind::Other("future".into()));
    }

    #[test]
    fn queries_become_url_query_strings() {
        assert_eq!(EntryQuery::default().to_query_string(), "after=0");
        let query = EntryQuery {
            after: Seq::new(42),
            kind: Some(EntryKind::Membership),
            limit: Some(10),
        };
        assert_eq!(query.to_query_string(), "after=42&kind=membership&limit=10");
    }
}
