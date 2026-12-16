//! The push stream, with reconnects that resume where they stopped.

use std::collections::VecDeque;
use std::time::Duration;

use reqwest::Response;
use tokio::time::Instant;

use crate::cbor::DecodeError;
use crate::client::{DriveClient, transport};
use crate::error::Error;
use crate::ids::Seq;
use crate::sse::{Event, SseFrame, SseParser};

/// Reconnect when nothing, not even a keep-alive, arrives for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const FIRST_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
#[error("no data on the push stream for {0:?}")]
struct IdleTimeout(Duration);

/// The push stream of one drive. Call [`EventStream::next`] in a loop.
///
/// The stream keeps the sequence number of the last entry it returned and
/// sends it as `Last-Event-ID` on every reconnect, so no entry is missed or
/// returned twice. A dropped connection is reopened at once; failed
/// attempts back off from 250 ms up to 30 s, or as long as the provider's
/// `Retry-After` asks.
#[derive(Debug)]
pub struct EventStream {
    drive: DriveClient,
    last_seq: Option<Seq>,
    connection: Option<Connection>,
    frames: VecDeque<SseFrame>,
    /// Failed attempts in a row, for the backoff.
    failures: u32,
    /// Don't reconnect before this. Kept until the wait is over, so a
    /// cancelled `next` doesn't shorten it.
    retry_at: Option<Instant>,
}

#[derive(Debug)]
struct Connection {
    response: Response,
    parser: SseParser,
    received: bool,
}

impl EventStream {
    pub(crate) fn new(drive: DriveClient, after: Option<Seq>) -> Self {
        Self {
            drive,
            last_seq: after,
            connection: None,
            frames: VecDeque::new(),
            failures: 0,
            retry_at: None,
        }
    }

    /// The sequence number of the last entry returned, or the starting point.
    #[must_use]
    pub fn last_seq(&self) -> Option<Seq> {
        self.last_seq
    }

    /// Waits for the next event, connecting or reconnecting as needed.
    ///
    /// Entries arrive in increasing sequence order, each once.
    ///
    /// # Cancel safety
    ///
    /// Cancel-safe: dropping the future, for example in `tokio::select!`,
    /// loses no event. The next call carries on where this one stopped.
    ///
    /// # Errors
    ///
    /// An error never ends the stream: call `next` again to carry on.
    ///
    /// - [`Error::Transport`] when the connection fails or goes quiet for
    ///   75 seconds. The next call reconnects, after a backoff.
    /// - [`Error::Api`] when the provider refuses the stream. A `401` or
    ///   `404` won't go away by retrying: check [`Error::is_retryable`].
    /// - [`Error::Decode`] for a frame that can't be decoded. The frame is
    ///   skipped.
    pub async fn next(&mut self) -> Result<Event, Error> {
        loop {
            if let Some(event) = self.next_buffered()? {
                return Ok(event);
            }
            let Some(connection) = self.connection.as_mut() else {
                self.connect().await?;
                continue;
            };
            match tokio::time::timeout(IDLE_TIMEOUT, connection.response.chunk()).await {
                Ok(Ok(Some(bytes))) => {
                    connection.received = true;
                    self.failures = 0;
                    match connection.parser.feed(&bytes) {
                        Ok(frames) => self.frames.extend(frames),
                        Err(err) => {
                            self.connection = None;
                            return Err(
                                DecodeError::with_source("unreadable push stream", err).into()
                            );
                        }
                    }
                }
                Ok(Ok(None)) => {
                    let received = connection.received;
                    self.connection = None;
                    if !received {
                        self.failed(None);
                    }
                }
                Ok(Err(err)) => {
                    self.connection = None;
                    self.failed(None);
                    return Err(transport(err));
                }
                Err(_) => {
                    self.connection = None;
                    self.failed(None);
                    return Err(transport(IdleTimeout(IDLE_TIMEOUT)));
                }
            }
        }
    }

    fn next_buffered(&mut self) -> Result<Option<Event>, Error> {
        while let Some(frame) = self.frames.pop_front() {
            match Event::from_frame(&frame)? {
                Some(Event::Entry(entry)) => {
                    if self.last_seq.is_some_and(|last| entry.seq <= last) {
                        continue;
                    }
                    self.last_seq = Some(entry.seq);
                    return Ok(Some(Event::Entry(entry)));
                }
                Some(event) => return Ok(Some(event)),
                None => {}
            }
        }
        Ok(None)
    }

    async fn connect(&mut self) -> Result<(), Error> {
        if let Some(at) = self.retry_at {
            tokio::time::sleep_until(at).await;
            self.retry_at = None;
        }
        let last_event_id = self.last_seq.map_or(0, Seq::get);
        let response = match self.drive.open_events(last_event_id).await {
            Ok(response) => response,
            Err(err) => {
                let retry_after = match &err {
                    Error::Api(api) => api.retry_after,
                    _ => None,
                };
                self.failed(retry_after);
                return Err(err);
            }
        };
        self.connection = Some(Connection {
            response,
            parser: SseParser::default(),
            received: false,
        });
        Ok(())
    }

    /// Records a failed attempt and sets when the next one may start: after
    /// the backoff, or after `retry_after` from the provider if longer.
    fn failed(&mut self, retry_after: Option<Duration>) {
        self.failures = self.failures.saturating_add(1);
        let doublings = (self.failures - 1).min(16);
        let backoff = FIRST_BACKOFF
            .saturating_mul(1 << doublings)
            .min(MAX_BACKOFF);
        let wait = retry_after.map_or(backoff, |asked| asked.max(backoff));
        self.retry_at = Some(Instant::now() + wait);
    }
}
