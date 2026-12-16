//! The sync API, served by axum.

mod auth;
mod drives;
mod entries;
mod events;
mod members;

use std::sync::Arc;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use serde::Serialize;
use slashfs_api::drive::{DriveRecord, Member, Quota, StorageLocation};
use slashfs_api::{DriveId, ErrorBody, ErrorCode, cbor};

use self::drives::{create_drive, delete_drive, discovery, get_drive, list_drives, session};
use self::entries::{delete_entry, list_entries, post_entries};
use self::events::events;
use self::members::{create_member, revoke_member, update_member};
use crate::state::{MockState, Shared};
use crate::{BUCKET, REGION};

type AppState = Arc<Shared>;

pub(crate) fn sync_api(shared: AppState) -> Router {
    Router::new()
        .route("/.well-known/slashfs-provider", get(discovery))
        .route("/v1/drives", post(create_drive).get(list_drives))
        .route("/v1/drives/{drive}", get(get_drive).delete(delete_drive))
        .route("/v1/drives/{drive}/members", post(create_member))
        .route(
            "/v1/drives/{drive}/members/{member}",
            patch(update_member).delete(revoke_member),
        )
        .route("/v1/drives/{drive}/session", post(session))
        .route(
            "/v1/drives/{drive}/entries",
            post(post_entries).get(list_entries),
        )
        .route("/v1/drives/{drive}/entries/{seq}", delete(delete_entry))
        .route("/v1/drives/{drive}/events", get(events))
        .with_state(shared)
}

fn cbor_response<T: Serialize>(status: StatusCode, value: &T) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, cbor::MEDIA_TYPE)],
        cbor::to_vec(value).unwrap(),
    )
        .into_response()
}

fn error(code: ErrorCode, message: &str) -> Response {
    let status = StatusCode::from_u16(code.status().unwrap()).unwrap();
    cbor_response(
        status,
        &ErrorBody {
            code,
            message: message.into(),
        },
    )
}

fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    cbor::from_slice(body).map_err(|err| error(ErrorCode::BadRequest, &err.to_string()))
}

fn record(shared: &Shared, id: &str, member: Member) -> DriveRecord {
    DriveRecord {
        id: DriveId::new(id).unwrap(),
        storage: StorageLocation {
            endpoint: shared.storage_endpoint.clone(),
            bucket: BUCKET.into(),
            prefix: format!("drives/{id}/"),
            region: REGION.into(),
        },
        quota: Some(Quota {
            bytes: 1 << 30,
            used: 0,
        }),
        member,
    }
}

fn fresh_id(state: &mut MockState, prefix: &str) -> String {
    state.next_id += 1;
    format!("{prefix}{:04}", state.next_id)
}
