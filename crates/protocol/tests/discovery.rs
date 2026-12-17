//! Discovery against the in-process mock relay.

use slashfs_protocol::discovery::{Discovery, Limits};
use slashfs_protocol::{Client, Error, RelayUrl};
use slashfs_relay_mock::MockRelay;

#[tokio::test]
async fn discovery_is_served_at_the_well_known_relay_path_without_an_auth_field() {
    let relay = MockRelay::start().await;
    let url = format!("{}.well-known/slashfs-relay", relay.url);

    let response = reqwest::get(&url).await.expect("relay answers");
    let status = response.status();
    let body = response.bytes().await.expect("body arrives");
    let doc: serde_json::Value = serde_json::from_slice(&body).expect("JSON document");

    assert_eq!(status, 200, "{url}");
    assert_eq!(doc["api"], serde_json::json!(["v1"]));
    assert!(doc.get("auth").is_none(), "{doc}");
}

#[tokio::test]
async fn discovery_reports_the_limits() {
    let relay = MockRelay::start().await;

    let doc = relay.client().discover().await.expect("discovery works");

    assert_eq!(doc.name.as_deref(), Some("mock"));
    assert_eq!(doc.limits, Limits::default());
}

#[tokio::test]
async fn discovery_refuses_a_relay_without_v1() {
    let relay = MockRelay::start_with(Discovery {
        api: vec!["v2".into()],
        name: None,
        limits: Limits::default(),
    })
    .await;

    let result = relay.client().discover().await;

    assert!(
        matches!(result, Err(Error::UnsupportedVersion { ref offered }) if offered == &["v2"]),
        "{result:?}"
    );
}

#[tokio::test]
async fn discovery_refuses_limits_below_the_minimums() {
    let relay = MockRelay::start_with(Discovery {
        api: vec!["v1".into()],
        name: None,
        limits: Limits {
            max_batch: 1,
            ..Limits::default()
        },
    })
    .await;

    let result = relay.client().discover().await;

    assert!(matches!(result, Err(Error::Decode(_))), "{result:?}");
}

#[tokio::test]
async fn unreachable_relays_are_transport_errors() {
    let url = RelayUrl::parse("http://127.0.0.1:1").expect("valid URL");
    let client = Client::new(url).expect("client builds");

    let result = client.discover().await;

    assert!(matches!(result, Err(Error::Transport(_))), "{result:?}");
}
