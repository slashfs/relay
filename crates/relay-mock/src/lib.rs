//! An in-process mock relay for slashfs tests.
//!
//! The relay protocol runs on axum on a loopback port, with in-memory
//! state. The mock follows the relay protocol v1 rules the client relies on:
//! discovery, drives, roles, revocation, entries and paging, and the push
//! stream with `Last-Event-ID` and `durable`.
//!
//! Tests get session tokens from the mock's Rust API rather than over HTTP:
//! [`MockRelay::new_drive`] for the drive's first owner and
//! [`MockRelay::add_member`] for other members.
//!
//! It also records what a relay can observe, such as the `Last-Event-ID` of
//! every push stream request, so tests can assert on it, and it can inject
//! faults such as dropped or refused push streams.
//!
//! ```no_run
//! # async fn example() {
//! use slashfs_protocol::Role;
//! use slashfs_relay_mock::MockRelay;
//!
//! let relay = MockRelay::start().await;
//! let (owner, record) = relay.new_drive().await;
//! let editor = relay.add_member(owner.id(), Role::Editor);
//! # }
//! ```

#![allow(
    clippy::unwrap_used,
    reason = "a failure inside the mock is a test bug and should fail the test at once"
)]
mod routes;
mod state;

use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use slashfs_protocol::discovery::{Discovery, Limits};
use slashfs_protocol::{Client, DriveClient, DriveId, DriveRecord, MemberId, RelayUrl, Role};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::routes::routes;
use crate::state::{MockState, Shared};

/// A running mock relay. It stops when the test's Tokio runtime ends.
pub struct MockRelay {
    /// The relay's base URL, on a loopback port.
    pub url: RelayUrl,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for MockRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockRelay")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl MockRelay {
    /// Starts a relay with the minimum limits.
    pub async fn start() -> Self {
        Self::start_with(Discovery {
            api: vec!["v1".into()],
            name: Some("mock".into()),
            limits: Limits::default(),
        })
        .await
    }

    /// Starts a relay that serves `discovery` as its discovery document.
    pub async fn start_with(discovery: Discovery) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(MockState {
                discovery,
                drives: BTreeMap::new(),
                next_id: 1,
                last_event_ids: Vec::new(),
                stream_requests: Vec::new(),
                refuse_streams: 0,
            }),
            drop_streams: watch::channel(0).0,
            revocations: watch::channel(0).0,
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = RelayUrl::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(serve_to_end(
            axum::serve(listener, routes(Arc::clone(&shared))).into_future(),
        ));

        Self { url, shared }
    }

    /// A client for this relay.
    #[must_use]
    pub fn client(&self) -> Client {
        Client::new(self.url.clone()).unwrap()
    }

    /// Creates a drive over HTTP and returns a client with the session token
    /// of its first owner.
    ///
    /// # Panics
    ///
    /// If the relay refuses to create the drive.
    pub async fn new_drive(&self) -> (DriveClient, DriveRecord) {
        let record = self.client().create_drive().await.unwrap();
        let token = self
            .shared
            .lock()
            .member_mut(record.id.as_str(), &record.member.id)
            .token
            .clone();
        (self.client().drive(record.id.clone(), token), record)
    }

    /// Adds a member with `role` to `drive` and returns a client with its
    /// session token.
    ///
    /// # Panics
    ///
    /// If `drive` doesn't exist.
    #[must_use]
    pub fn add_member(&self, drive: &DriveId, role: Role) -> DriveClient {
        let (_, token) = self.shared.lock().add_member(drive.as_str(), role);
        self.client().drive(drive.clone(), token)
    }

    /// Revokes `member` of `drive` at once: its session token stops working
    /// and its open push streams close.
    ///
    /// # Panics
    ///
    /// If `drive` or `member` doesn't exist.
    pub fn revoke(&self, drive: &DriveId, member: &MemberId) {
        self.shared
            .lock()
            .member_mut(drive.as_str(), member)
            .revoked = true;
        self.shared.revocations.send_modify(|n| *n += 1);
    }

    /// Closes every open push stream, as a network blip would.
    pub fn drop_streams(&self) {
        self.shared.drop_streams.send_modify(|n| *n += 1);
    }

    /// Answers the next `count` push stream requests with `503` and
    /// `Retry-After: 1`.
    pub fn refuse_streams(&self, count: u32) {
        self.shared.lock().refuse_streams = count;
    }

    /// When each push stream request arrived, in order.
    pub fn stream_requests(&self) -> Vec<Instant> {
        self.shared.lock().stream_requests.clone()
    }

    /// The `Last-Event-ID` header of every push stream request, in order.
    pub fn last_event_ids(&self) -> Vec<Option<String>> {
        self.shared.lock().last_event_ids.clone()
    }
}

/// Runs the server until it ends. The mock has nobody to report a failure
/// to, so the error only ends the server.
async fn serve_to_end<E>(serving: impl Future<Output = Result<(), E>>) {
    let _unreported = serving.await;
}
