//! Types and client for the slashfs Provider API v1.
//!
//! A provider keeps a drive's encrypted data, carries changes between
//! members' machines and decides who may connect. This crate speaks the
//! [Provider API v1](https://github.com/slashfs/relay/blob/main/docs/provider-api/v1.md):
//!
//! - **types** for every sync API request and response, encoded as CBOR with
//!   [`cbor`], which providers can reuse for their side;
//! - a **client** for discovery, drives, members, storage sessions, entries
//!   and the push stream: start at [`Client`];
//! - **storage** access through the S3 subset, with storage keys renewed
//!   before they expire: see [`Storage`];
//! - an incremental **Server-Sent Events** parser, [`sse::SseParser`].
//!
//! This crate knows nothing about what entries or objects contain. Bodies
//! and objects are opaque bytes; encryption and signing happen above it.
//!
//! ```no_run
//! # async fn example() -> Result<(), slashfs_api::Error> {
//! use slashfs_api::{Client, Credential, NewEntry, ProviderUrl};
//!
//! let url = ProviderUrl::parse("https://fs.example.com")?;
//! let client = Client::new(url)?;
//! client.discover().await?;
//!
//! let account = client.account(Credential::new("api-key"));
//! let record = account.create_drive().await?;
//! let drive = account.drive(record.id.clone());
//!
//! let storage = drive.storage(&record.storage)?;
//! storage.put("c/0001", b"ciphertext".to_vec()).await?;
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
mod storage;
#[cfg(test)]
mod testing;
mod url;

pub use crate::client::{AccountClient, Client, DriveClient};
pub use crate::discovery::{Discovery, Limits};
pub use crate::drive::{
    CreateMemberRequest, CreatedMember, DriveRecord, ExpiryChange, Member, SessionKeys,
    StorageLocation, UpdateMemberRequest,
};
pub use crate::entry::{Entry, EntryKind, EntryPage, EntryQuery, NewEntry};
pub use crate::error::{ApiError, Error, ErrorBody, ErrorCode, Operation, StorageErrorKind};
pub use crate::events::EventStream;
pub use crate::ids::{Credential, DriveId, InvalidId, InvalidRole, MemberId, Role, Seq, Timestamp};
pub use crate::sse::Event;
pub use crate::storage::{ObjectInfo, STORAGE_KEY_RENEWAL_MARGIN, Storage, StorageWriter};
pub use crate::url::{InvalidUrl, ProviderUrl};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Client>();
    assert_send_sync::<AccountClient>();
    assert_send_sync::<DriveClient>();
    assert_send_sync::<Storage>();
    assert_send_sync::<StorageWriter>();
    assert_send_sync::<EventStream>();
    assert_send_sync::<Error>();
    assert_send_sync::<Event>();
};
