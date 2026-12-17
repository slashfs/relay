//! Who is calling: a member of the drive, or nobody the relay knows.

use axum::http::{HeaderMap, header};
use axum::response::Response;
use slashfs_protocol::{ErrorCode, Member};

use super::error;
use crate::state::MockState;

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// Finds the caller's member in `drive` by its session token, enforcing
/// revocation.
pub(super) fn caller(
    state: &MockState,
    drive: &str,
    headers: &HeaderMap,
) -> Result<Member, Response> {
    let Some(token) = bearer(headers) else {
        return Err(error(ErrorCode::Unauthenticated, "no session token"));
    };
    let known_anywhere = state
        .drives
        .values()
        .any(|d| d.members.values().any(|m| m.token.expose() == token));
    if !known_anywhere {
        return Err(error(ErrorCode::Unauthenticated, "unknown session token"));
    }
    let Some(found) = state
        .drives
        .get(drive)
        .and_then(|d| d.members.values().find(|m| m.token.expose() == token))
    else {
        return Err(error(ErrorCode::NotFound, "no such drive"));
    };
    if found.revoked {
        return Err(error(ErrorCode::CredentialRevoked, "revoked"));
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
