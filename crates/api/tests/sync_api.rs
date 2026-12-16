//! The sync API client against the in-process mock provider.

use std::time::Duration;

use slashfs_api::discovery::{AuthMethods, Discovery, Limits};
use slashfs_api::{
    CreateMemberRequest, Credential, Error, ErrorCode, ExpiryChange, ProviderUrl, Role, Timestamp,
    UpdateMemberRequest,
};
use slashfs_provider_mock::MockProvider;

#[tokio::test]
async fn discovery_reports_sign_in_methods_and_limits() {
    let provider = MockProvider::start().await;

    let doc = provider.client().discover().await.expect("discovery works");

    assert!(doc.auth.api_key);
    assert_eq!(doc.limits, Limits::default());
}

#[tokio::test]
async fn discovery_refuses_a_provider_without_v1() {
    let provider = MockProvider::start_with(Discovery {
        api: vec!["v2".into()],
        name: None,
        auth: AuthMethods::default(),
        limits: Limits::default(),
    })
    .await;

    let result = provider.client().discover().await;

    assert!(
        matches!(result, Err(Error::UnsupportedVersion { ref offered }) if offered == &["v2"]),
        "{result:?}"
    );
}

#[tokio::test]
async fn unreachable_providers_are_transport_errors() {
    let url = ProviderUrl::parse("http://127.0.0.1:1").expect("valid URL");
    let client = slashfs_api::Client::new(url).expect("client builds");

    let result = client.discover().await;

    assert!(matches!(result, Err(Error::Transport(_))), "{result:?}");
}

#[tokio::test]
async fn an_account_creates_lists_reads_and_deletes_drives() {
    let provider = MockProvider::start().await;
    let account = provider.client().account(provider.account_key.clone());

    let first = account.create_drive().await.expect("create works");
    let second = account.create_drive().await.expect("create works");
    let listed = account.list_drives().await.expect("list works");
    let read = account
        .drive(first.id.clone())
        .get()
        .await
        .expect("get works");

    assert_eq!(listed, [first.clone(), second.clone()]);
    assert_eq!(read, first);
    assert_eq!(read.member.role, Role::Owner);
    assert!(read.storage.prefix.ends_with('/'));

    account
        .drive(first.id.clone())
        .delete()
        .await
        .expect("delete works");

    let gone = account.drive(first.id.clone()).get().await;
    assert_eq!(
        gone.expect_err("deleted").code(),
        Some(&ErrorCode::NotFound)
    );
    assert_eq!(account.list_drives().await.expect("list works"), [second]);
}

#[tokio::test]
async fn an_unknown_credential_is_unauthenticated() {
    let provider = MockProvider::start().await;
    let account = provider.client().account(Credential::new("wrong"));

    let err = account.create_drive().await.expect_err("refused");

    let Error::Api(api) = &err else {
        panic!("expected an API error, got {err:?}")
    };
    assert_eq!(api.status, 401);
    assert_eq!(api.code, Some(ErrorCode::Unauthenticated));
    assert!(!err.is_retryable());
}

#[tokio::test]
async fn a_member_credential_sees_its_drive_and_role_only() {
    let provider = MockProvider::start().await;
    let account = provider.client().account(provider.account_key.clone());
    let drive = account.create_drive().await.expect("create works");
    let other = account.create_drive().await.expect("create works");
    let owner = account.drive(drive.id.clone());

    let created = owner
        .create_member(&CreateMemberRequest {
            role: Role::Viewer,
            expires_at: None,
        })
        .await
        .expect("owners add members");
    let viewer = provider
        .client()
        .drive(drive.id.clone(), created.credential.clone());
    let record = viewer.get().await.expect("members read the record");
    let elsewhere = provider
        .client()
        .drive(other.id.clone(), created.credential)
        .get()
        .await;

    assert_eq!(record.member, created.member);
    assert_eq!(
        elsewhere.expect_err("other drive").code(),
        Some(&ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn only_owners_manage_members() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let editor = provider.add_member(&owner, Role::Editor).await;

    let result = editor
        .create_member(&CreateMemberRequest {
            role: Role::Owner,
            expires_at: None,
        })
        .await;

    assert_eq!(
        result.expect_err("refused").code(),
        Some(&ErrorCode::Forbidden)
    );
}

#[tokio::test]
async fn owners_change_roles_and_expiry() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let viewer = provider.add_member(&owner, Role::Viewer).await;
    let id = viewer.get().await.expect("works").member.id;
    let later = Timestamp::now().saturating_add(Duration::from_secs(3600));

    let promoted = owner
        .update_member(
            &id,
            &UpdateMemberRequest {
                role: Some(Role::Editor),
                expires_at: ExpiryChange::Set(later),
            },
        )
        .await
        .expect("owners change members");
    let cleared = owner
        .update_member(
            &id,
            &UpdateMemberRequest {
                role: None,
                expires_at: ExpiryChange::Clear,
            },
        )
        .await
        .expect("owners change members");

    assert_eq!(
        (promoted.role, promoted.expires_at),
        (Role::Editor, Some(later))
    );
    assert_eq!((cleared.role, cleared.expires_at), (Role::Editor, None));
    assert_eq!(viewer.get().await.expect("works").member, cleared);
}

#[tokio::test]
async fn a_revoked_member_is_refused_with_its_own_code() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let editor = provider.add_member(&owner, Role::Editor).await;
    let id = editor.get().await.expect("works").member.id;

    owner.revoke_member(&id).await.expect("owners revoke");

    let err = editor.get().await.expect_err("revoked");
    assert_eq!(err.code(), Some(&ErrorCode::CredentialRevoked));
}

#[tokio::test]
async fn an_expired_member_is_refused_with_its_own_code() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;
    let soon = Timestamp::now().saturating_add(Duration::from_secs(1));
    let created = owner
        .create_member(&CreateMemberRequest {
            role: Role::Editor,
            expires_at: Some(soon),
        })
        .await
        .expect("owners add members");
    let member = provider
        .client()
        .drive(owner.id().clone(), created.credential);

    tokio::time::sleep(Duration::from_millis(2100)).await;

    let err = member.get().await.expect_err("expired");
    assert_eq!(err.code(), Some(&ErrorCode::CredentialExpired));
}

#[tokio::test]
async fn sessions_issue_keys_that_expire_within_15_minutes() {
    let provider = MockProvider::start().await;
    let (owner, _) = provider.new_drive().await;

    let keys = owner.session().await.expect("session works");

    let max = Timestamp::now().saturating_add(Duration::from_secs(15 * 60));
    assert!(keys.expires_at <= max);
    assert!(!keys.access_key_id.is_empty());
}

#[tokio::test]
async fn discovery_refuses_limits_below_the_minimums() {
    let provider = MockProvider::start_with(Discovery {
        api: vec!["v1".into()],
        name: None,
        auth: AuthMethods::default(),
        limits: Limits {
            max_batch: 1,
            ..Limits::default()
        },
    })
    .await;

    let result = provider.client().discover().await;

    assert!(matches!(result, Err(Error::Decode(_))), "{result:?}");
}
