//! Drives and session tokens against the in-process mock relay.

use slashfs_protocol::{Error, ErrorCode, Role, SessionToken};
use slashfs_relay_mock::MockRelay;

#[tokio::test]
async fn the_creator_reads_and_deletes_its_drive() {
    let relay = MockRelay::start().await;
    let (owner, record) = relay.new_drive().await;

    let read = owner.get().await.expect("get works");
    owner.delete().await.expect("delete works");
    let gone = owner.get().await;

    assert_eq!(read, record);
    assert_eq!(read.member.role, Role::Owner);
    assert_eq!(
        gone.expect_err("deleted").code(),
        Some(&ErrorCode::Unauthenticated)
    );
}

#[tokio::test]
async fn every_created_drive_gets_its_own_id() {
    let relay = MockRelay::start().await;

    let (first, _) = relay.new_drive().await;
    let (second, _) = relay.new_drive().await;

    assert_ne!(first.id(), second.id());
}

#[tokio::test]
async fn an_unknown_session_token_is_unauthenticated() {
    let relay = MockRelay::start().await;
    let (_, record) = relay.new_drive().await;
    let stranger = relay.client().drive(record.id, SessionToken::new("wrong"));

    let err = stranger.get().await.expect_err("refused");

    let Error::Api(api) = &err else {
        panic!("expected an API error, got {err:?}")
    };
    assert_eq!(api.status, 401);
    assert_eq!(api.code, Some(ErrorCode::Unauthenticated));
    assert!(!err.is_retryable());
}

#[tokio::test]
async fn members_read_the_drive_record_with_their_own_role() {
    let relay = MockRelay::start().await;
    let (owner, _) = relay.new_drive().await;
    let viewer = relay.add_member(owner.id(), Role::Viewer);

    let record = viewer.get().await.expect("members read the record");

    assert_eq!(&record.id, owner.id());
    assert_eq!(record.member.role, Role::Viewer);
}

#[tokio::test]
async fn only_owners_delete_a_drive() {
    let relay = MockRelay::start().await;
    let (owner, _) = relay.new_drive().await;
    let editor = relay.add_member(owner.id(), Role::Editor);

    let result = editor.delete().await;

    assert_eq!(
        result.expect_err("refused").code(),
        Some(&ErrorCode::Forbidden)
    );
    assert!(owner.get().await.is_ok());
}

#[tokio::test]
async fn a_revoked_member_is_refused_with_its_own_code() {
    let relay = MockRelay::start().await;
    let (owner, _) = relay.new_drive().await;
    let editor = relay.add_member(owner.id(), Role::Editor);
    let id = editor.get().await.expect("works").member.id;

    relay.revoke(owner.id(), &id);

    let err = editor.get().await.expect_err("revoked");
    assert_eq!(err.code(), Some(&ErrorCode::CredentialRevoked));
}
