//! Discovery and drives.

use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use slashfs_protocol::Role;
use slashfs_protocol::drive::CreateDriveRequest;
use tokio::sync::broadcast;

use super::auth::{caller, require_owner};
use super::{AppState, cbor_response, decode, record};
use crate::state::DriveState;

pub(super) async fn discovery(State(shared): State<AppState>) -> Response {
    let doc = shared.lock().discovery.clone();
    (
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_vec(&doc).unwrap(),
    )
        .into_response()
}

pub(super) async fn create_drive(State(shared): State<AppState>, body: Bytes) -> Response {
    shared.create_gate.pass().await;
    let mut state = shared.lock();
    if let Err(response) = decode::<CreateDriveRequest>(&body) {
        return response;
    }
    let id = state.fresh_id("d");
    state.drives.insert(
        id.clone(),
        DriveState {
            members: BTreeMap::new(),
            entries: Vec::new(),
            next_seq: 1,
            durable: None,
            events: broadcast::channel(1024).0,
        },
    );
    let (owner, _) = state.add_member(&id, Role::Owner);
    if std::mem::take(&mut state.offline_after_create) {
        shared.offline.send_replace(true);
    }
    cbor_response(StatusCode::CREATED, &record(&id, owner))
}

pub(super) async fn get_drive(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
) -> Response {
    let state = shared.lock();
    match caller(&state, &drive, &headers) {
        Ok(member) => cbor_response(StatusCode::OK, &record(&drive, member)),
        Err(response) => response,
    }
}

pub(super) async fn delete_drive(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
) -> Response {
    shared.delete_gate.pass().await;
    let mut state = shared.lock();
    if let Err(response) = caller(&state, &drive, &headers).and_then(|m| require_owner(&m)) {
        return response;
    }
    state.drives.remove(&drive);
    drop(state);
    shared.revocations.send_modify(|n| *n += 1);
    StatusCode::NO_CONTENT.into_response()
}
