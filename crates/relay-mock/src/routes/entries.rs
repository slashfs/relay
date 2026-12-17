//! Posting, listing and deleting entries.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use slashfs_protocol::entry::{EntryPage, PostEntriesRequest, PostEntriesResponse};
use slashfs_protocol::{Entry, EntryKind, ErrorCode, Event, Seq};

use super::auth::{caller, require_owner};
use super::{AppState, cbor_response, decode, error};

pub(super) async fn post_entries(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut state = shared.lock();
    let member = match caller(&state, &drive, &headers) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let request: PostEntriesRequest = match decode(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let limits = state.discovery.limits;
    if request.entries.is_empty() {
        return error(ErrorCode::BadRequest, "empty batch");
    }
    if request.entries.len() as u64 > limits.max_batch
        || request
            .entries
            .iter()
            .any(|e| e.body.len() as u64 > limits.max_entry_bytes)
    {
        return error(ErrorCode::TooLarge, "over the limits");
    }
    for entry in &request.entries {
        let allowed = match entry.kind {
            EntryKind::Log => member.role.can_write(),
            EntryKind::Membership => member.role.is_owner(),
            EntryKind::Other(_) => return error(ErrorCode::BadRequest, "unknown entry kind"),
        };
        if !allowed {
            return error(ErrorCode::Forbidden, "role can't post this kind");
        }
    }
    let drive_state = state.drives.get_mut(&drive).unwrap();
    let mut seqs = Vec::with_capacity(request.entries.len());
    for new in request.entries {
        let entry = Entry {
            seq: Seq::new(drive_state.next_seq).unwrap(),
            kind: new.kind,
            member: member.id.clone(),
            body: new.body,
        };
        drive_state.next_seq += 1;
        seqs.push(entry.seq);
        drive_state.entries.push(entry.clone());
        drive_state.publish(Event::Entry(entry));
    }
    let last = *seqs.last().unwrap();
    drive_state.durable = Some(last);
    drive_state.publish(Event::Durable(last));
    cbor_response(StatusCode::CREATED, &PostEntriesResponse { seqs })
}

pub(super) async fn list_entries(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let state = shared.lock();
    if let Err(response) = caller(&state, &drive, &headers) {
        return response;
    }
    let max_page = state.discovery.limits.max_page;
    let after: u64 = match query.get("after").map(|a| a.parse()) {
        None => 0,
        Some(Ok(after)) => after,
        Some(Err(_)) => return error(ErrorCode::BadRequest, "bad after"),
    };
    let limit: u64 = match query.get("limit").map(|l| l.parse()) {
        None => max_page,
        Some(Ok(limit)) if (1..=max_page).contains(&limit) => limit,
        Some(_) => return error(ErrorCode::BadRequest, "bad limit"),
    };
    let kind = query.get("kind").map(|k| EntryKind::from(k.clone()));
    let drive_state = &state.drives[&drive];
    let window: Vec<&Entry> = drive_state
        .entries
        .iter()
        .filter(|e| e.seq.get() > after)
        .take(usize::try_from(limit).unwrap())
        .collect();
    let next = if window.len() as u64 == limit {
        window.last().map(|e| e.seq)
    } else {
        None
    };
    let entries = window
        .into_iter()
        .filter(|e| kind.as_ref().is_none_or(|k| &e.kind == k))
        .cloned()
        .collect();
    cbor_response(StatusCode::OK, &EntryPage { entries, next })
}

pub(super) async fn delete_entry(
    State(shared): State<AppState>,
    Path((drive, seq)): Path<(String, u64)>,
    headers: HeaderMap,
) -> Response {
    let mut state = shared.lock();
    if let Err(response) = caller(&state, &drive, &headers).and_then(|m| require_owner(&m)) {
        return response;
    }
    let entries = &mut state.drives.get_mut(&drive).unwrap().entries;
    let before = entries.len();
    entries.retain(|e| e.seq.get() != seq);
    if entries.len() == before {
        return error(ErrorCode::NotFound, "no such entry");
    }
    StatusCode::NO_CONTENT.into_response()
}
