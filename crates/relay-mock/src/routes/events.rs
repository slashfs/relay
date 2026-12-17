//! The push stream.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use slashfs_protocol::{Entry, ErrorCode, Event};
use tokio::sync::mpsc;

use super::auth::caller;
use super::{AppState, error};

pub(super) async fn events(
    State(shared): State<AppState>,
    Path(drive): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut state = shared.lock();
    let header_value = headers
        .get("last-event-id")
        .map(|v| v.to_str().unwrap_or_default().to_owned());
    state.last_event_ids.push(header_value);
    state.stream_requests.push(Instant::now());
    if state.refuse_streams > 0 {
        state.refuse_streams -= 1;
        return (
            [(header::RETRY_AFTER, "1")],
            error(ErrorCode::Unavailable, "try again later"),
        )
            .into_response();
    }
    let member = match caller(&state, &drive, &headers) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let last_id: u64 = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let drive_state = &state.drives[&drive];
    let mut live = drive_state.events.subscribe();
    let replay: Vec<Entry> = if headers.contains_key("last-event-id") {
        drive_state
            .entries
            .iter()
            .filter(|e| e.seq.get() > last_id)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let durable = drive_state.durable;
    let mut sent = replay
        .last()
        .map_or(drive_state.next_seq - 1, |e| e.seq.get());
    drop(state);

    let (tx, rx) = mpsc::channel::<String>(64);
    let mut drop_streams = shared.drop_streams.subscribe();
    let mut revocations = shared.revocations.subscribe();
    let watcher = Arc::clone(&shared);
    tokio::spawn(async move {
        for entry in replay {
            if tx
                .send(Event::Entry(entry).to_sse().unwrap())
                .await
                .is_err()
            {
                return;
            }
        }
        if let Some(durable) = durable
            && tx
                .send(Event::Durable(durable).to_sse().unwrap())
                .await
                .is_err()
        {
            return;
        }
        loop {
            tokio::select! {
                _ = drop_streams.changed() => return,
                _ = revocations.changed() => {
                    let state = watcher.lock();
                    let gone = state.drives.get(&drive).is_none_or(|d| {
                        d.members.get(&member.id).is_none_or(|m| m.revoked)
                    });
                    if gone {
                        return;
                    }
                }
                event = live.recv() => {
                    let Ok(event) = event else { return };
                    if let Event::Entry(entry) = &event {
                        if entry.seq.get() <= sent {
                            continue;
                        }
                        sent = entry.seq.get();
                    }
                    if tx.send(event.to_sse().unwrap()).await.is_err() {
                        return;
                    }
                }
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<_, Infallible>(frame), rx))
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}
