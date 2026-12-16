//! Posting and paging entries against the in-process mock provider.

use slashfs_api::{DriveClient, EntryKind, EntryQuery, ErrorCode, NewEntry, Role, Seq};
use slashfs_provider_mock::MockProvider;

/// Follows `next` until it is absent and returns every entry body seen.
async fn read_all(drive: &DriveClient, mut query: EntryQuery) -> Vec<Vec<u8>> {
    let mut bodies = Vec::new();
    loop {
        let page = drive.entries(&query).await.expect("paging works");
        bodies.extend(page.entries.into_iter().map(|e| e.body));
        match page.next {
            Some(next) => query.after = Some(next),
            None => return bodies,
        }
    }
}

#[tokio::test]
async fn posted_entries_get_increasing_sequence_numbers_in_request_order() {
    let provider = MockProvider::start().await;
    let (drive, _) = provider.new_drive().await;

    let first = drive
        .post_entries(&[NewEntry::log(b"a".to_vec()), NewEntry::log(b"b".to_vec())])
        .await
        .expect("owners post");
    let second = drive
        .post_entries(&[NewEntry::membership(b"c".to_vec())])
        .await
        .expect("owners post");

    let all: Vec<Seq> = first.iter().chain(&second).copied().collect();
    assert_eq!(all.len(), 3);
    assert!(all.windows(2).all(|pair| pair[0] < pair[1]), "{all:?}");
}

#[tokio::test]
async fn entries_come_back_with_their_sender_and_unchanged_body() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let editor = provider.add_member(&owner, Role::Editor).await;
    let editor_id = editor.get().await.expect("works").member.id;
    let body = vec![0, 159, 146, 150, 255];

    let seqs = editor
        .post_entries(&[NewEntry::log(body.clone())])
        .await
        .expect("editors post log entries");
    let page = owner.entries(&EntryQuery::default()).await.expect("works");

    assert_eq!(page.entries.len(), 1);
    let entry = &page.entries[0];
    assert_eq!(entry.seq, seqs[0]);
    assert_eq!(entry.kind, EntryKind::Log);
    assert_eq!(entry.member, editor_id);
    assert_eq!(entry.body, body);
    assert_eq!(page.next, None);
}

#[tokio::test]
async fn paging_with_after_returns_every_entry_exactly_once() {
    let provider = MockProvider::start().await;
    let (drive, _) = provider.new_drive().await;
    let bodies: Vec<Vec<u8>> = (0..25u8).map(|i| vec![i]).collect();
    for chunk in bodies.chunks(10) {
        let batch: Vec<NewEntry> = chunk.iter().cloned().map(NewEntry::log).collect();
        let _ = drive.post_entries(&batch).await.expect("owners post");
    }

    let read = read_all(
        &drive,
        EntryQuery {
            limit: Some(7),
            ..EntryQuery::default()
        },
    )
    .await;

    assert_eq!(read, bodies);
}

#[tokio::test]
async fn paging_starts_after_the_given_sequence_number() {
    let provider = MockProvider::start().await;
    let (drive, _) = provider.new_drive().await;
    let seqs = drive
        .post_entries(&[
            NewEntry::log(b"1".to_vec()),
            NewEntry::log(b"2".to_vec()),
            NewEntry::log(b"3".to_vec()),
        ])
        .await
        .expect("owners post");

    let read = read_all(&drive, EntryQuery::after(Some(seqs[0]))).await;

    assert_eq!(read, [b"2".to_vec(), b"3".to_vec()]);
}

#[tokio::test]
async fn the_kind_filter_returns_only_that_kind_across_pages() {
    let provider = MockProvider::start().await;
    let (drive, _) = provider.new_drive().await;
    let mut batch = Vec::new();
    for i in 0..12u8 {
        batch.push(if i % 3 == 0 {
            NewEntry::membership(vec![i])
        } else {
            NewEntry::log(vec![i])
        });
    }
    let _ = drive.post_entries(&batch).await.expect("owners post");

    let read = read_all(
        &drive,
        EntryQuery {
            kind: Some(EntryKind::Membership),
            limit: Some(2),
            ..EntryQuery::default()
        },
    )
    .await;

    assert_eq!(read, [vec![0], vec![3], vec![6], vec![9]]);
}

#[tokio::test]
async fn viewers_cant_post_and_editors_cant_post_membership_entries() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let viewer = provider.add_member(&owner, Role::Viewer).await;
    let editor = provider.add_member(&owner, Role::Editor).await;

    let by_viewer = viewer.post_entries(&[NewEntry::log(b"x".to_vec())]).await;
    let by_editor = editor
        .post_entries(&[NewEntry::membership(b"x".to_vec())])
        .await;

    assert_eq!(
        by_viewer.expect_err("refused").code(),
        Some(&ErrorCode::Forbidden)
    );
    assert_eq!(
        by_editor.expect_err("refused").code(),
        Some(&ErrorCode::Forbidden)
    );
}

#[tokio::test]
async fn a_batch_with_one_refused_entry_stores_nothing() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let editor = provider.add_member(&owner, Role::Editor).await;

    let result = editor
        .post_entries(&[
            NewEntry::log(b"ok".to_vec()),
            NewEntry::membership(b"no".to_vec()),
        ])
        .await;

    assert!(result.is_err());
    let page = owner.entries(&EntryQuery::default()).await.expect("works");
    assert!(page.entries.is_empty());
}

#[tokio::test]
async fn batches_over_the_advertised_limit_are_too_large() {
    let provider = MockProvider::start().await;
    let (drive, _) = provider.new_drive().await;
    let limits = provider.client().discover().await.expect("works").limits;
    let count = usize::try_from(limits.max_batch).expect("fits") + 1;
    let batch = vec![NewEntry::log(b"x".to_vec()); count];

    let result = drive.post_entries(&batch).await;

    assert_eq!(
        result.expect_err("refused").code(),
        Some(&ErrorCode::TooLarge)
    );
}

#[tokio::test]
async fn owners_delete_entries_and_others_cant() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let editor = provider.add_member(&owner, Role::Editor).await;
    let seqs = owner
        .post_entries(&[
            NewEntry::log(b"old".to_vec()),
            NewEntry::log(b"new".to_vec()),
        ])
        .await
        .expect("owners post");

    let by_editor = editor.delete_entry(seqs[0]).await;
    owner.delete_entry(seqs[0]).await.expect("owners delete");
    let again = owner.delete_entry(seqs[0]).await;

    assert_eq!(
        by_editor.expect_err("refused").code(),
        Some(&ErrorCode::Forbidden)
    );
    assert_eq!(again.expect_err("gone").code(), Some(&ErrorCode::NotFound));
    assert_eq!(
        read_all(&owner, EntryQuery::default()).await,
        [b"new".to_vec()]
    );
}
