//! Who is calling: the account, a member, or nobody the provider knows.

use axum::http::{HeaderMap, header};
use axum::response::Response;
use slashfs_api::drive::Member;
use slashfs_api::{ErrorCode, Timestamp};

use super::error;
use crate::state::MockState;

pub(super) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

pub(super) fn require_account(state: &MockState, headers: &HeaderMap) -> Result<(), Response> {
    if bearer(headers) == Some(state.account_key.as_str()) {
        Ok(())
    } else {
        Err(error(ErrorCode::Unauthenticated, "unknown credential"))
    }
}

/// Finds the caller's member in `drive`, enforcing revocation and expiry.
pub(super) fn caller(
    state: &MockState,
    drive: &str,
    headers: &HeaderMap,
) -> Result<Member, Response> {
    let Some(token) = bearer(headers) else {
        return Err(error(ErrorCode::Unauthenticated, "no credential"));
    };
    let known_anywhere = token == state.account_key
        || state
            .drives
            .values()
            .any(|d| d.members.values().any(|m| m.credential == token));
    if !known_anywhere {
        return Err(error(ErrorCode::Unauthenticated, "unknown credential"));
    }
    let Some(drive) = state.drives.get(drive) else {
        return Err(error(ErrorCode::NotFound, "no such drive"));
    };
    if token == state.account_key {
        return Ok(drive.members[&drive.account_member].member.clone());
    }
    let Some(found) = drive.members.values().find(|m| m.credential == token) else {
        return Err(error(ErrorCode::NotFound, "no such drive"));
    };
    if found.revoked {
        return Err(error(ErrorCode::CredentialRevoked, "revoked"));
    }
    if found
        .member
        .expires_at
        .is_some_and(|at| at <= Timestamp::now())
    {
        return Err(error(ErrorCode::CredentialExpired, "expired"));
    }
    Ok(found.member.clone())
}

pub(super) fn require_owner(member: &Member) -> Result<(), Response> {
    if member.role.is_owner() {
        Ok(())
    } else {
        Err(error(ErrorCode::Forbidden, "owners only"))
    }
}
