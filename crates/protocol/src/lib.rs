//! Wire types and client for the slashfs relay protocol v1.
//!
//! A relay carries a drive's changes between members' machines and stores
//! its encrypted blobs, and it holds no accounts. This crate speaks the
//! [relay protocol v1](https://github.com/slashfs/relay/blob/main/docs/protocol/v1.md):
//!
//! - **types** for every request and response, encoded as CBOR with
//!   [`cbor`], which relays can reuse for their side;
//! - a **client** for discovery, drives, entries and the push stream: start
//!   at [`Client`];
//! - an incremental **Server-Sent Events** parser, [`sse::SseParser`].
//!
//! This crate knows nothing about what entries contain. Bodies are opaque
//! bytes; encryption and signing happen above it.
//!
//! ```no_run
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use slashfs_protocol::{Client, DriveId, NewEntry, RelayUrl, SessionToken};
//!
//! let url = RelayUrl::parse("https://relay.example.com")?;
//! let client = Client::new(url)?;
//! client.discover().await?;
//!
//! let drive = client.drive(DriveId::new("d1")?, SessionToken::new("session-token"));
//! drive.post_entries(&[NewEntry::log(b"signed ciphertext".to_vec())]).await?;
//! # Ok(())
//! # }
//! ```

pub mod cbor;
mod client;
pub mod discovery;
pub mod drive;
pub mod entry;
mod error;
mod events;
mod ids;
pub mod sse;
#[cfg(test)]
mod testing;
mod url;

pub use crate::client::{Client, DriveClient};
pub use crate::discovery::{Discovery, Limits};
pub use crate::drive::{DriveRecord, Member};
pub use crate::entry::{Entry, EntryKind, EntryPage, EntryQuery, NewEntry};
pub use crate::error::{ApiError, Error, ErrorBody, ErrorCode};
pub use crate::events::EventStream;
pub use crate::ids::{
    DriveId, InvalidId, InvalidRole, MemberId, Role, Seq, SessionToken, Timestamp,
};
pub use crate::sse::Event;
pub use crate::url::{InvalidUrl, RelayUrl};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Client>();
    assert_send_sync::<DriveClient>();
    assert_send_sync::<EventStream>();
    assert_send_sync::<Error>();
    assert_send_sync::<Event>();
};
