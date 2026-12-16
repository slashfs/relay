//! The storage API through OpenDAL, against the mock provider's S3 subset.

use std::time::Duration;

use slashfs_api::{
    DriveClient, DriveRecord, Error, ErrorCode, Role, STORAGE_KEY_RENEWAL_MARGIN, Storage,
    StorageErrorKind, StorageLocation, UpdateMemberRequest,
};
use slashfs_provider_mock::MockProvider;

fn storage_of(drive: &DriveClient, record: &DriveRecord) -> Storage {
    drive.storage(&record.storage).expect("valid endpoint")
}

/// Bytes that differ at every offset, so a wrong range shows.
fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i % 251).expect("fits"))
        .collect()
}

#[tokio::test]
async fn objects_round_trip_whole_and_by_range() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let storage = storage_of(&owner, &record);
    let data = pattern(100_000);

    storage.put("c/abc", data.clone()).await.expect("put works");

    assert_eq!(storage.get("c/abc").await.expect("get works"), data);
    assert_eq!(
        storage
            .get_range("c/abc", 1000..1010)
            .await
            .expect("range works"),
        data[1000..1010]
    );
    assert_eq!(
        storage
            .get_range("c/abc", 99_990..)
            .await
            .expect("range works"),
        data[99_990..]
    );
    assert_eq!(
        storage
            .head("c/abc")
            .await
            .expect("head works")
            .map(|i| i.size),
        Some(100_000)
    );
    assert_eq!(storage.head("c/missing").await.expect("head works"), None);
}

#[tokio::test]
async fn reading_a_missing_object_is_not_found() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;

    let err = storage_of(&owner, &record)
        .get("c/none")
        .await
        .expect_err("missing");

    assert_eq!(err.storage_kind(), Some(StorageErrorKind::NotFound));
}

#[tokio::test]
async fn objects_are_write_once() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let storage = storage_of(&owner, &record);
    storage
        .put("d", b"header".to_vec())
        .await
        .expect("first put works");

    let err = storage
        .put("d", b"forged".to_vec())
        .await
        .expect_err("taken");

    assert_eq!(err.storage_kind(), Some(StorageErrorKind::AlreadyExists));
    assert_eq!(
        storage.get("d").await.expect("get works"),
        b"header".as_slice()
    );
}

#[tokio::test]
async fn listing_is_ordered_and_honours_start_after() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let storage = storage_of(&owner, &record);
    for key in ["k/0003-c", "k/0001-a", "k/0002-b", "c/other"] {
        storage
            .put(key, key.as_bytes().to_vec())
            .await
            .expect("put works");
    }

    let all = storage.list("k/", None).await.expect("list works");
    let later = storage
        .list("k/", Some("k/0001-a"))
        .await
        .expect("list works");

    assert_eq!(all, ["k/0001-a", "k/0002-b", "k/0003-c"]);
    assert_eq!(later, ["k/0002-b", "k/0003-c"]);
}

#[tokio::test]
async fn owners_delete_objects() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let storage = storage_of(&owner, &record);
    storage
        .put("c/gone", b"x".to_vec())
        .await
        .expect("put works");

    storage.delete("c/gone").await.expect("owners delete");

    assert_eq!(storage.head("c/gone").await.expect("head works"), None);
}

#[tokio::test]
async fn roles_limit_what_storage_keys_allow() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    storage_of(&owner, &record)
        .put("c/shared", b"x".to_vec())
        .await
        .expect("owners put");
    let viewer = storage_of(&provider.add_member(&owner, Role::Viewer).await, &record);
    let editor = storage_of(&provider.add_member(&owner, Role::Editor).await, &record);

    assert_eq!(
        viewer.get("c/shared").await.expect("viewers read"),
        b"x".as_slice()
    );
    assert_eq!(
        viewer.list("c/", None).await.expect("viewers list"),
        ["c/shared"]
    );
    let viewer_put = viewer
        .put("c/new", b"y".to_vec())
        .await
        .expect_err("refused");
    editor
        .put("c/new", b"y".to_vec())
        .await
        .expect("editors put");
    let editor_delete = editor.delete("c/new").await.expect_err("refused");

    assert_eq!(viewer_put.storage_kind(), Some(StorageErrorKind::Denied));
    assert_eq!(editor_delete.storage_kind(), Some(StorageErrorKind::Denied));
}

#[tokio::test]
async fn large_objects_stream_up_in_parts() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let storage = storage_of(&owner, &record);
    let data = pattern(20 * 1024 * 1024 + 123);

    let mut writer = storage.writer("k/0001-big").await.expect("writer opens");
    for piece in data.chunks(3 * 1024 * 1024) {
        writer.write(piece.to_vec()).await.expect("write works");
    }
    writer.close().await.expect("upload completes");

    assert_eq!(storage.get("k/0001-big").await.expect("get works"), data);
}

#[tokio::test]
async fn storage_keys_are_renewed_the_margin_before_they_expire() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let lead = Duration::from_secs(16);
    provider.set_session_lifetime(STORAGE_KEY_RENEWAL_MARGIN + lead);
    let storage = storage_of(&owner, &record);

    storage.put("c/1", b"1".to_vec()).await.expect("put works");
    tokio::time::sleep(lead + Duration::from_secs(1)).await;
    storage.put("c/2", b"2".to_vec()).await.expect("put works");

    let issued = provider.keys_issued();
    assert_eq!(issued.len(), 2, "{issued:?}");
    assert_eq!(provider.keys_used().last(), Some(&issued[1]));
}

#[tokio::test]
async fn sessions_within_the_margin_still_serve_every_operation() {
    let lifetimes = [
        STORAGE_KEY_RENEWAL_MARGIN / 2,
        STORAGE_KEY_RENEWAL_MARGIN,
        STORAGE_KEY_RENEWAL_MARGIN + Duration::from_secs(5),
    ];
    for lifetime in lifetimes {
        let provider = MockProvider::start().await;
        let (owner, record) = provider.new_drive().await;
        provider.set_session_lifetime(lifetime);
        let storage = storage_of(&owner, &record);

        for i in 0..3 {
            storage
                .put(&format!("c/{i}"), b"x".to_vec())
                .await
                .unwrap_or_else(|err| panic!("put with {lifetime:?} sessions: {err:?}"));
        }

        let issued = provider.keys_issued();
        assert!((1..=3).contains(&issued.len()), "{lifetime:?}: {issued:?}");
    }
}

#[tokio::test]
async fn a_revoked_members_storage_keys_stop_working_at_once() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let editor_client = provider.add_member(&owner, Role::Editor).await;
    let id = editor_client.get().await.expect("works").member.id;
    let editor = storage_of(&editor_client, &record);
    editor
        .put("c/before", b"x".to_vec())
        .await
        .expect("put works");

    owner.revoke_member(&id).await.expect("owners revoke");

    let err = editor.get("c/before").await.expect_err("revoked");

    let issued = provider.keys_issued();
    assert_eq!(provider.keys_used().last(), issued.last());
    assert_eq!(err.code(), Some(&ErrorCode::CredentialRevoked), "{err:?}");
}

#[tokio::test]
async fn storage_errors_report_a_failed_session() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let editor_client = provider.add_member(&owner, Role::Editor).await;
    let id = editor_client.get().await.expect("works").member.id;
    owner.revoke_member(&id).await.expect("owners revoke");

    let err = storage_of(&editor_client, &record)
        .get("c/any")
        .await
        .expect_err("revoked");

    assert_eq!(err.code(), Some(&ErrorCode::CredentialRevoked), "{err:?}");
}

#[tokio::test]
async fn storage_refuses_plain_http_to_a_remote_endpoint() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let location = StorageLocation {
        endpoint: "http://storage.example.com".into(),
        ..record.storage
    };

    let result = owner.storage(&location);

    assert!(matches!(result, Err(Error::InvalidUrl(_))), "{result:?}");
}

#[tokio::test]
async fn storage_keys_are_renewed_when_a_role_change_refuses_them() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let member = provider.add_member(&owner, Role::Viewer).await;
    let id = member.get().await.expect("works").member.id;
    let storage = storage_of(&member, &record);
    assert_eq!(storage.head("c/x").await.expect("viewers head"), None);

    let _ = owner
        .update_member(
            &id,
            &UpdateMemberRequest {
                role: Some(Role::Editor),
                ..UpdateMemberRequest::default()
            },
        )
        .await
        .expect("owners promote");

    storage
        .put("c/x", b"x".to_vec())
        .await
        .expect("editors put");
    assert_eq!(provider.keys_issued().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_operations_each_report_their_own_failed_session() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let editor_client = provider.add_member(&owner, Role::Editor).await;
    let id = editor_client.get().await.expect("works").member.id;
    owner.revoke_member(&id).await.expect("owners revoke");
    let storage = storage_of(&editor_client, &record);

    let tasks: Vec<_> = (0..16)
        .map(|i| {
            let storage = storage.clone();
            tokio::spawn(async move { storage.get(&format!("c/{i}")).await })
        })
        .collect();

    for task in tasks {
        let err = task.await.expect("task runs").expect_err("revoked");
        assert_eq!(err.code(), Some(&ErrorCode::CredentialRevoked), "{err:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_operations_refused_by_storage_renew_the_keys_once() {
    let provider = MockProvider::start().await;
    let (owner, record) = provider.new_drive().await;
    let member = provider.add_member(&owner, Role::Viewer).await;
    let id = member.get().await.expect("works").member.id;
    let storage = storage_of(&member, &record);
    assert_eq!(storage.head("c/x").await.expect("viewers head"), None);
    let _ = owner
        .update_member(
            &id,
            &UpdateMemberRequest {
                role: Some(Role::Editor),
                ..UpdateMemberRequest::default()
            },
        )
        .await
        .expect("owners promote");

    let tasks: Vec<_> = (0..16)
        .map(|i| {
            let storage = storage.clone();
            tokio::spawn(async move { storage.put(&format!("c/{i}"), b"x".to_vec()).await })
        })
        .collect();

    for task in tasks {
        task.await.expect("task runs").expect("editors put");
    }
    assert_eq!(provider.keys_issued().len(), 2);
}
