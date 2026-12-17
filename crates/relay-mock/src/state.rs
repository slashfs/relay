//! The in-memory state behind the routes and the Rust API.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use slashfs_protocol::discovery::Discovery;
use slashfs_protocol::{Entry, Event, Member, MemberId, Role, Seq, SessionToken};
use tokio::sync::{broadcast, watch};

pub(crate) struct Shared {
    pub(crate) state: Mutex<MockState>,
    /// Bumped to close every open push stream.
    pub(crate) drop_streams: watch::Sender<u64>,
    /// Bumped on every revocation, so streams re-check their member.
    pub(crate) revocations: watch::Sender<u64>,
    /// Set to stop the relay.
    pub(crate) offline: watch::Sender<bool>,
    /// Holds drive creations unanswered.
    pub(crate) create_gate: Gate,
    /// Holds drive deletions unanswered.
    pub(crate) delete_gate: Gate,
}

pub(crate) struct MockState {
    pub(crate) discovery: Discovery,
    pub(crate) drives: BTreeMap<String, DriveState>,
    pub(crate) next_id: u64,
    pub(crate) last_event_ids: Vec<Option<String>>,
    pub(crate) stream_requests: Vec<Instant>,
    pub(crate) refuse_streams: u32,
    pub(crate) offline_after_create: bool,
}

pub(crate) struct DriveState {
    pub(crate) members: BTreeMap<MemberId, MemberState>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) next_seq: u64,
    pub(crate) durable: Option<Seq>,
    pub(crate) events: broadcast::Sender<Event>,
}

pub(crate) struct MemberState {
    pub(crate) member: Member,
    pub(crate) token: SessionToken,
    pub(crate) revoked: bool,
}

impl MockState {
    pub(crate) fn fresh_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{:04}", self.next_id)
    }

    /// Adds a member with `role` to `drive`, with a fresh session token.
    pub(crate) fn add_member(&mut self, drive: &str, role: Role) -> (Member, SessionToken) {
        let member = Member {
            id: MemberId::new(self.fresh_id("m")).unwrap(),
            role,
            expires_at: None,
        };
        let token = SessionToken::new(self.fresh_id("session-"));
        self.drives.get_mut(drive).unwrap().members.insert(
            member.id.clone(),
            MemberState {
                member: member.clone(),
                token: token.clone(),
                revoked: false,
            },
        );
        (member, token)
    }

    pub(crate) fn member_mut(&mut self, drive: &str, member: &MemberId) -> &mut MemberState {
        self.drives
            .get_mut(drive)
            .unwrap()
            .members
            .get_mut(member)
            .unwrap()
    }
}

impl DriveState {
    /// Sends `event` to the drive's open push streams. A drive with no open
    /// stream has nobody to tell, so the send failing then is fine.
    pub(crate) fn publish(&self, event: Event) {
        let _no_open_stream = self.events.send(event);
    }
}

/// Keeps requests of one call unanswered while it is held.
pub(crate) struct Gate {
    held: watch::Sender<bool>,
    waiting: watch::Sender<usize>,
}

impl Gate {
    pub(crate) fn new() -> Self {
        Self {
            held: watch::channel(false).0,
            waiting: watch::channel(0).0,
        }
    }

    pub(crate) fn set_held(&self, held: bool) {
        self.held.send_replace(held);
    }

    /// Waits while the gate is held, counted among the waiting requests
    /// until it passes or its request is dropped.
    pub(crate) async fn pass(&self) {
        let mut held = self.held.subscribe();
        if !*held.borrow() {
            return;
        }
        self.waiting.send_modify(|n| *n += 1);
        let _counted = Waiting(&self.waiting);
        let _sender_dropped = held.wait_for(|&held| !held).await;
    }

    /// Waits until at least `count` requests wait at the gate.
    pub(crate) async fn wait_for_waiting(&self, count: usize) {
        let mut waiting = self.waiting.subscribe();
        let _sender_dropped = waiting.wait_for(|&waiting| waiting >= count).await;
    }
}

/// One request counted as waiting at a [`Gate`] while it lives.
struct Waiting<'a>(&'a watch::Sender<usize>);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, MockState> {
        self.state.lock().unwrap()
    }
}
