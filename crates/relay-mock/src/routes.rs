//! The relay protocol, served by axum.

mod auth;
mod drives;
mod entries;
mod events;

use std::sync::Arc;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::Serialize;
use slashfs_protocol::drive::Quota;
use slashfs_protocol::{DriveId, DriveRecord, ErrorBody, ErrorCode, Member, cbor};

use self::drives::{create_drive, delete_drive, discovery, get_drive};
use self::entries::{delete_entry, list_entries, post_entries};
use self::events::events;
use crate::state::Shared;

type AppState = Arc<Shared>;

pub(crate) fn routes(shared: AppState) -> Router {
    Router::new()
        .route("/.well-known/slashfs-relay", get(discovery))
        .route("/v1/drives", post(create_drive))
        .route("/v1/drives/{drive}", get(get_drive).delete(delete_drive))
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

fn record(id: &str, member: Member) -> DriveRecord {
    DriveRecord {
        id: DriveId::new(id).unwrap(),
        quota: Some(Quota {
            bytes: 1 << 30,
            used: 0,
        }),
        member,
    }
}
