//! The push stream against the in-process mock relay.

use std::time::Duration;

use slashfs_protocol::{Entry, Error, ErrorCode, Event, EventStream, NewEntry, Role, Seq};
use slashfs_relay_mock::MockRelay;

async fn next_event(stream: &mut EventStream) -> Result<Event, Error> {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("an event arrives within 5 s")
}

/// The next entry, skipping `durable` events.
async fn next_entry(stream: &mut EventStream) -> Entry {
    loop {
        match next_event(stream).await.expect("stream works") {
            Event::Entry(entry) => return entry,
            Event::Durable(_) => {}
            other => panic!("unexpected event {other:?}"),
        }
    }
}

/// The next `durable` event's mark, skipping entries.
async fn next_durable(stream: &mut EventStream) -> Seq {
    loop {
        if let Event::Durable(through) = next_event(stream).await.expect("stream works") {
            return through;
        }
    }
}

#[tokio::test]
async fn entries_from_another_member_arrive_then_become_durable() {
    let relay = MockRelay::start().await;
    let (owner, _) = relay.new_drive().await;
    let editor = relay.add_member(owner.id(), Role::Editor);
    let mut stream = owner.events(None);

    let seqs = editor
        .post_entries(&[NewEntry::log(b"hello".to_vec())])
        .await
        .expect("editors post");
    let entry = next_entry(&mut stream).await;
    let durable = next_durable(&mut stream).await;

    assert_eq!(entry.seq, seqs[0]);
    assert_eq!(entry.body, b"hello");
    assert!(durable >= seqs[0]);
}

#[tokio::test]
async fn starting_after_a_sequence_number_replays_what_came_later() {
    let relay = MockRelay::start().await;
    let (drive, _) = relay.new_drive().await;
    let seqs = drive
        .post_entries(&[
            NewEntry::log(b"1".to_vec()),
            NewEntry::log(b"2".to_vec()),
            NewEntry::log(b"3".to_vec()),
        ])
        .await
        .expect("owners post");

    let mut from_start = drive.events(None);
    let mut after_first = drive.events(Some(seqs[0]));

    assert_eq!(next_entry(&mut from_start).await.body, b"1");
    assert_eq!(next_entry(&mut after_first).await.body, b"2");
    assert_eq!(next_entry(&mut after_first).await.body, b"3");
    assert_eq!(after_first.last_seq(), Some(seqs[2]));
}

#[tokio::test]
async fn a_dropped_stream_resumes_without_gaps_or_repeats() {
    let relay = MockRelay::start().await;
    let (drive, _) = relay.new_drive().await;
    let mut stream = drive.events(None);
    let before = drive
        .post_entries(&[NewEntry::log(b"before".to_vec())])
        .await
        .expect("owners post");
    assert_eq!(next_entry(&mut stream).await.body, b"before");

    relay.drop_streams();
    for body in [b"gap-1", b"gap-2"] {
        let _ = drive
            .post_entries(&[NewEntry::log(body.to_vec())])
            .await
            .expect("owners post");
    }
    relay.drop_streams();
    let _ = drive
        .post_entries(&[NewEntry::log(b"after".to_vec())])
        .await
        .expect("owners post");

    let mut received = Vec::new();
    for _ in 0..3 {
        received.push(next_entry(&mut stream).await.body);
    }
    assert_eq!(
        received,
        [b"gap-1".to_vec(), b"gap-2".to_vec(), b"after".to_vec()]
    );
    let resumed_from = relay.last_event_ids();
    assert_eq!(resumed_from.first(), Some(&Some("0".to_owned())));
    assert_eq!(resumed_from.get(1), Some(&Some(before[0].to_string())));
}

#[tokio::test]
async fn a_revoked_members_stream_ends_with_a_final_error() {
    let relay = MockRelay::start().await;
    let (owner, _) = relay.new_drive().await;
    let viewer = relay.add_member(owner.id(), Role::Viewer);
    let id = viewer.get().await.expect("works").member.id;
    let mut stream = viewer.events(None);
    let _ = owner
        .post_entries(&[NewEntry::log(b"x".to_vec())])
        .await
        .expect("owners post");
    assert_eq!(next_entry(&mut stream).await.body, b"x");

    relay.revoke(owner.id(), &id);

    let err = loop {
        match next_event(&mut stream).await {
            Ok(Event::Durable(_)) => {}
            Ok(other) => panic!("unexpected event {other:?}"),
            Err(err) => break err,
        }
    };
    assert_eq!(err.code(), Some(&ErrorCode::CredentialRevoked));
    assert!(!err.is_retryable());
}

#[tokio::test]
async fn a_refused_stream_waits_as_long_as_retry_after_asks_even_when_cancelled() {
    let relay = MockRelay::start().await;
    let (drive, _) = relay.new_drive().await;
    relay.refuse_streams(1);
    let mut stream = drive.events(None);

    let refused = next_event(&mut stream).await.expect_err("refused");
    assert_eq!(refused.code(), Some(&ErrorCode::Unavailable));
    assert_eq!(refused_retry_after(&refused), Some(Duration::from_secs(1)));
    let cancelled = tokio::time::timeout(Duration::from_millis(200), stream.next()).await;
    assert!(cancelled.is_err());
    let _ = drive
        .post_entries(&[NewEntry::log(b"x".to_vec())])
        .await
        .expect("owners post");
    assert_eq!(next_entry(&mut stream).await.body, b"x");

    let requests = relay.stream_requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[1] - requests[0] >= Duration::from_secs(1));
}

fn refused_retry_after(err: &Error) -> Option<Duration> {
    match err {
        Error::Api(api) => api.retry_after,
        _ => None,
    }
}
