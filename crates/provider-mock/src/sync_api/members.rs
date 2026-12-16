//! Drive members: adding, updating and revoking them.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use slashfs_api::drive::{CreatedMember, ExpiryChange, Member, UpdateMemberRequest};
use slashfs_api::{CreateMemberRequest, Credential, ErrorCode, MemberId, Timestamp};

use super::auth::{caller, require_owner};
use super::{AppState, cbor_response, decode, error, fresh_id};
use crate::state::MemberState;

pub(super) async fn create_member(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut state = shared.lock();
    if let Err(response) = caller(&state, &drive, &headers).and_then(|m| require_owner(&m)) {
        return response;
    }
    let request: CreateMemberRequest = match decode(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    if request.expires_at.is_some_and(|at| at <= Timestamp::now()) {
        return error(ErrorCode::BadRequest, "expiry must be in the future");
    }
    let member = Member {
        id: MemberId::new(fresh_id(&mut state, "m")).unwrap(),
        role: request.role,
        expires_at: request.expires_at,
    };
    let credential = fresh_id(&mut state, "member-credential-");
    let drive_state = state.drives.get_mut(&drive).unwrap();
    drive_state.members.insert(
        member.id.clone(),
        MemberState {
            member: member.clone(),
            credential: credential.clone(),
            revoked: false,
        },
    );
    cbor_response(
        StatusCode::CREATED,
        &CreatedMember {
            member,
            credential: Credential::new(credential),
        },
    )
}

pub(super) async fn update_member(
    State(shared): State<AppState>,
    Path((drive, member)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut state = shared.lock();
    if let Err(response) = caller(&state, &drive, &headers).and_then(|m| require_owner(&m)) {
        return response;
    }
    let request: UpdateMemberRequest = match decode(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let drive_state = state.drives.get_mut(&drive).unwrap();
    let Some(target) = MemberId::new(member)
        .ok()
        .and_then(|id| drive_state.members.get_mut(&id))
    else {
        return error(ErrorCode::NotFound, "no such member");
    };
    if let Some(role) = request.role {
        target.member.role = role;
    }
    match request.expires_at {
        ExpiryChange::Keep => {}
        ExpiryChange::Clear => target.member.expires_at = None,
        ExpiryChange::Set(at) => target.member.expires_at = Some(at),
    }
    let member = target.member.clone();
    cbor_response(StatusCode::OK, &member)
}

pub(super) async fn revoke_member(
    State(shared): State<AppState>,
    Path((drive, member)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let mut state = shared.lock();
    if let Err(response) = caller(&state, &drive, &headers).and_then(|m| require_owner(&m)) {
        return response;
    }
    let drive_state = state.drives.get_mut(&drive).unwrap();
    let Some(id) = MemberId::new(member).ok() else {
        return error(ErrorCode::NotFound, "no such member");
    };
    if id == drive_state.account_member {
        return error(
            ErrorCode::Conflict,
            "can't revoke the account's owner member",
        );
    }
    let Some(target) = drive_state.members.get_mut(&id) else {
        return error(ErrorCode::NotFound, "no such member");
    };
    target.revoked = true;
    drop(state);
    shared.revocations.send_modify(|n| *n += 1);
    StatusCode::NO_CONTENT.into_response()
}
