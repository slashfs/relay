//! An in-process mock provider for slashfs tests.
//!
//! The sync API runs on axum and the storage API on `s3s-fs`, both on
//! loopback ports, sharing one in-memory state. The mock follows the
//! Provider API v1 rules the client relies on: discovery, API keys, drives,
//! members, roles on both parts, revocation and expiry, short-lived storage
//! keys with a real SigV4 check, entries and paging, and the push stream
//! with `Last-Event-ID` and `durable`.
//!
//! It also records what a provider can observe, such as the storage keys
//! issued and used, so tests can assert on it, and it can inject faults
//! such as dropped or refused push streams.
//!
//! ```no_run
//! # async fn example() {
//! use slashfs_api::Role;
//! use slashfs_provider_mock::MockProvider;
//!
//! let provider = MockProvider::start().await;
//! let (owner, record) = provider.new_drive().await;
//! let editor = provider.add_member(&owner, Role::Editor).await;
//! # }
//! ```

#![allow(
    clippy::unwrap_used,
    reason = "a failure inside the mock is a test bug and should fail the test at once"
)]
mod state;
mod storage;
mod sync_api;

use std::collections::{BTreeMap, HashMap};
use std::future::IntoFuture;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slashfs_api::discovery::{AuthMethods, Discovery, Limits};
use slashfs_api::drive::DriveRecord;
use slashfs_api::{Client, CreateMemberRequest, Credential, DriveClient, ProviderUrl, Role};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::state::{Gate, MockState, Shared};
use crate::storage::spawn_storage;
use crate::sync_api::sync_api;

/// The S3 bucket of every drive.
pub const BUCKET: &str = "bucket";
/// The SigV4 region of every drive.
pub const REGION: &str = "us-east-1";

/// A sync API call that [`MockProvider::hold`] can keep unanswered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// `POST /v1/drives`: create a drive.
    CreateDrive,
    /// `DELETE /v1/drives/{drive}`: delete a drive.
    DeleteDrive,
}

/// A running mock provider. It stops when the test's Tokio runtime ends.
pub struct MockProvider {
    /// The sync API's base URL, on a loopback port.
    pub url: ProviderUrl,
    /// The account's API key.
    pub account_key: Credential,
    shared: Arc<Shared>,
    _storage_root: tempfile::TempDir,
}

impl std::fmt::Debug for MockProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockProvider")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl MockProvider {
    /// Starts a provider offering API-key sign-in and the minimum limits.
    pub async fn start() -> Self {
        Self::start_with(Discovery {
            api: vec!["v1".into()],
            name: Some("mock".into()),
            auth: AuthMethods {
                oauth: None,
                api_key: true,
            },
            limits: Limits::default(),
        })
        .await
    }

    /// Starts a provider that serves `discovery` as its discovery document.
    pub async fn start_with(discovery: Discovery) -> Self {
        let storage_root = tempfile::tempdir().unwrap();
        std::fs::create_dir(storage_root.path().join(BUCKET)).unwrap();
        let s3_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let storage_endpoint = format!("http://{}", s3_listener.local_addr().unwrap());

        let shared = Arc::new(Shared {
            state: Mutex::new(MockState {
                discovery,
                account_key: "account-api-key".into(),
                drives: BTreeMap::new(),
                next_id: 1,
                session_lifetime: Duration::from_secs(15 * 60),
                keys: HashMap::new(),
                keys_issued: Vec::new(),
                keys_used: Vec::new(),
                last_event_ids: Vec::new(),
                stream_requests: Vec::new(),
                refuse_streams: 0,
                offline_after_create: false,
            }),
            drop_streams: watch::channel(0).0,
            revocations: watch::channel(0).0,
            offline: watch::channel(false).0,
            create_gate: Gate::new(),
            delete_gate: Gate::new(),
            storage_endpoint,
        });

        spawn_storage(s3_listener, storage_root.path(), Arc::clone(&shared));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url =
            ProviderUrl::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let app = sync_api(Arc::clone(&shared));
        let offline = went_offline(shared.offline.subscribe());
        tokio::spawn(serve_to_end(
            axum::serve(listener, app)
                .with_graceful_shutdown(offline)
                .into_future(),
        ));

        Self {
            url,
            account_key: Credential::new("account-api-key"),
            shared,
            _storage_root: storage_root,
        }
    }

    /// A client for this provider.
    #[must_use]
    pub fn client(&self) -> Client {
        Client::new(self.url.clone()).unwrap()
    }

    /// Closes every open push stream, as a network blip would.
    pub fn drop_streams(&self) {
        self.shared.drop_streams.send_modify(|n| *n += 1);
    }

    /// Makes new storage sessions last `lifetime`.
    pub fn set_session_lifetime(&self, lifetime: Duration) {
        self.shared.lock().session_lifetime = lifetime;
    }

    /// Access key IDs of every storage session issued, in order.
    pub fn keys_issued(&self) -> Vec<String> {
        self.shared.lock().keys_issued.clone()
    }

    /// Secret access keys of every storage session issued, in order.
    pub fn secrets_issued(&self) -> Vec<String> {
        let state = self.shared.lock();
        state
            .keys_issued
            .iter()
            .filter_map(|id| state.keys.get(id))
            .map(|key| key.secret.clone())
            .collect()
    }

    /// Answers the next `count` push stream requests with `503` and
    /// `Retry-After: 1`.
    pub fn refuse_streams(&self, count: u32) {
        self.shared.lock().refuse_streams = count;
    }

    /// Stops the sync API right after it answers the next drive creation,
    /// as if the provider went down mid-command: later requests can't
    /// connect. The storage API keeps running.
    pub fn go_offline_after_next_drive_create(&self) {
        self.shared.lock().offline_after_create = true;
    }

    /// Accepts `call` requests from now on but doesn't answer them, as a
    /// provider that hangs would, until [`Self::release`].
    pub fn hold(&self, call: Call) {
        self.gate(call).set_held(true);
    }

    /// Answers the held `call` requests, and later ones at once.
    pub fn release(&self, call: Call) {
        self.gate(call).set_held(false);
    }

    /// Waits until at least `count` `call` requests are held unanswered.
    pub async fn wait_for_held(&self, call: Call, count: usize) {
        self.gate(call).wait_for_waiting(count).await;
    }

    fn gate(&self, call: Call) -> &Gate {
        match call {
            Call::CreateDrive => &self.shared.create_gate,
            Call::DeleteDrive => &self.shared.delete_gate,
        }
    }

    /// When each push stream request arrived, in order.
    pub fn stream_requests(&self) -> Vec<Instant> {
        self.shared.lock().stream_requests.clone()
    }

    /// The `Last-Event-ID` header of every push stream request, in order.
    pub fn last_event_ids(&self) -> Vec<Option<String>> {
        self.shared.lock().last_event_ids.clone()
    }

    /// Access key IDs of every storage request received, in order.
    pub fn keys_used(&self) -> Vec<String> {
        self.shared.lock().keys_used.clone()
    }
}

impl MockProvider {
    /// A new drive, and a client for it with the account credential.
    pub async fn new_drive(&self) -> (DriveClient, DriveRecord) {
        let account = self.client().account(self.account_key.clone());
        let record = account.create_drive().await.unwrap();
        (account.drive(record.id.clone()), record)
    }

    /// A new member of `owner`'s drive, and a client with its credential.
    pub async fn add_member(&self, owner: &DriveClient, role: Role) -> DriveClient {
        let created = owner
            .create_member(&CreateMemberRequest {
                role,
                expires_at: None,
            })
            .await
            .unwrap();
        self.client().drive(owner.id().clone(), created.credential)
    }
}

/// Waits until the sync API is set offline. A dropped sender can't set it
/// any more, so that ends the wait too.
async fn went_offline(mut offline: watch::Receiver<bool>) {
    let _sender_dropped = offline.wait_for(|&offline| offline).await;
}

/// Runs a server or one of its connections until it ends. The mock has
/// nobody to report a failure to, such as a client that hangs up
/// mid-request, so the error ends only that server or connection.
pub(crate) async fn serve_to_end<E>(serving: impl Future<Output = Result<(), E>>) {
    let _unreported = serving.await;
}
