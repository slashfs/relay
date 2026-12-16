//! Discovery, drives and storage sessions.

use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use slashfs_api::drive::{DriveList, Member, SessionKeys};
use slashfs_api::{MemberId, Role, Timestamp};
use tokio::sync::broadcast;

use super::auth::{caller, require_account, require_owner};
use super::{AppState, cbor_response, decode, fresh_id, record};
use crate::state::{DriveState, IssuedKey, MemberState};

pub(super) async fn discovery(State(shared): State<AppState>) -> Response {
    let doc = shared.lock().discovery.clone();
    (
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_vec(&doc).unwrap(),
    )
        .into_response()
}

pub(super) async fn create_drive(
    State(shared): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    shared.create_gate.pass().await;
    let mut state = shared.lock();
    if let Err(response) = require_account(&state, &headers) {
        return response;
    }
    if let Err(response) = decode::<slashfs_api::drive::CreateDriveRequest>(&body) {
        return response;
    }
    let id = fresh_id(&mut state, "d");
    let member_id = MemberId::new(fresh_id(&mut state, "m")).unwrap();
    let member = Member {
        id: member_id.clone(),
        role: Role::Owner,
        expires_at: None,
    };
    let credential = state.account_key.clone();
    state.drives.insert(
        id.clone(),
        DriveState {
            account_member: member_id.clone(),
            members: BTreeMap::from([(
                member_id,
                MemberState {
                    member: member.clone(),
                    credential,
                    revoked: false,
                },
            )]),
            entries: Vec::new(),
            next_seq: 1,
            durable: None,
            events: broadcast::channel(1024).0,
        },
    );
    if std::mem::take(&mut state.offline_after_create) {
        shared.offline.send_replace(true);
    }
    cbor_response(StatusCode::CREATED, &record(&shared, &id, member))
}

pub(super) async fn list_drives(State(shared): State<AppState>, headers: HeaderMap) -> Response {
    let state = shared.lock();
    if let Err(response) = require_account(&state, &headers) {
        return response;
    }
    let drives = state
        .drives
        .iter()
        .map(|(id, d)| record(&shared, id, d.members[&d.account_member].member.clone()))
        .collect();
    cbor_response(StatusCode::OK, &DriveList { drives })
}

pub(super) async fn get_drive(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
) -> Response {
    let state = shared.lock();
    match caller(&state, &drive, &headers) {
        Ok(member) => cbor_response(StatusCode::OK, &record(&shared, &drive, member)),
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

pub(super) async fn session(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut state = shared.lock();
    let member = match caller(&state, &drive, &headers) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let mut expires_at = Timestamp::now().saturating_add(state.session_lifetime);
    if let Some(member_expiry) = member.expires_at {
        expires_at = expires_at.min(member_expiry);
    }
    let access_key_id = fresh_id(&mut state, "AK");
    let secret = fresh_id(&mut state, "secret-");
    state.keys.insert(
        access_key_id.clone(),
        IssuedKey {
            secret: secret.clone(),
            drive,
            member: member.id,
            role: member.role,
            expires_at,
        },
    );
    state.keys_issued.push(access_key_id.clone());
    cbor_response(
        StatusCode::OK,
        &SessionKeys {
            access_key_id,
            secret_access_key: secret,
            session_token: None,
            expires_at,
        },
    )
}
