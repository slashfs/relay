//! Server-Sent Events: a frame parser, and the push stream's two event types.
//!
//! [`SseParser`] follows the parsing rules of the WHATWG HTML standard's
//! "Server-sent events" section. It is incremental: feed it bytes as they
//! arrive and it hands back each complete frame.

use std::mem;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::cbor::{self, DecodeError};
use crate::entry::{Durable, Entry};
use crate::ids::Seq;

/// The media type of the push stream.
pub const MEDIA_TYPE: &str = "text/event-stream";

/// The default limit on the bytes of one frame, generous for a 1 MiB entry in base64.
pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// One dispatched Server-Sent Events frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseFrame {
    /// The `event` field, or `"message"` when the frame had none.
    pub event: String,
    /// The `data` lines, joined with `\n`.
    pub data: String,
    /// The `id` field, if the frame set one.
    pub id: Option<String>,
}

/// A frame bigger than the parser's limit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Server-Sent Events frame exceeds {limit} bytes")]
pub struct FrameTooLarge {
    limit: usize,
}

/// An incremental Server-Sent Events parser.
#[derive(Debug)]
pub struct SseParser {
    max_frame_bytes: usize,
    /// Bytes of the current, unfinished line.
    line: Vec<u8>,
    /// The previous chunk ended with `\r`, so a leading `\n` belongs to it.
    after_cr: bool,
    start: Start,
    event: String,
    data: String,
    id: Option<String>,
}

/// How far the parser is past the stream's optional leading byte order mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// The stream so far is the first `bom_seen` bytes of a byte order mark.
    Deciding { bom_seen: usize },
    /// The byte order mark, if any, is behind; every byte is data.
    Started,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_FRAME_BYTES)
    }
}

impl SseParser {
    /// A parser that refuses frames larger than `max_frame_bytes`.
    #[must_use]
    pub fn new(max_frame_bytes: usize) -> Self {
        Self {
            max_frame_bytes,
            line: Vec::new(),
            after_cr: false,
            start: Start::Deciding { bom_seen: 0 },
            event: String::new(),
            data: String::new(),
            id: None,
        }
    }

    /// Parses `chunk` and returns every frame it completes.
    ///
    /// # Errors
    ///
    /// Returns [`FrameTooLarge`] when a frame grows past the limit. The
    /// parser is then unusable; open a new connection with a new parser.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, FrameTooLarge> {
        let mut frames = Vec::new();
        let Start::Deciding { bom_seen } = self.start else {
            self.feed_lines(chunk, &mut frames)?;
            return Ok(frames);
        };
        let take = chunk.len().min(BOM.len() - bom_seen);
        if chunk[..take] != BOM[bom_seen..bom_seen + take] {
            self.start = Start::Started;
            self.feed_lines(&BOM[..bom_seen], &mut frames)?;
            self.feed_lines(chunk, &mut frames)?;
        } else if bom_seen + take == BOM.len() {
            self.start = Start::Started;
            self.feed_lines(&chunk[take..], &mut frames)?;
        } else {
            self.start = Start::Deciding {
                bom_seen: bom_seen + take,
            };
        }
        Ok(frames)
    }

    fn feed_lines(
        &mut self,
        mut chunk: &[u8],
        frames: &mut Vec<SseFrame>,
    ) -> Result<(), FrameTooLarge> {
        if self.after_cr && chunk.first() == Some(&b'\n') {
            chunk = &chunk[1..];
        }
        self.after_cr = false;
        while let Some(end) = chunk.iter().position(|&b| b == b'\n' || b == b'\r') {
            self.grow(end)?;
            self.line.extend_from_slice(&chunk[..end]);
            let line = mem::take(&mut self.line);
            if let Some(frame) = self.process_line(&line) {
                frames.push(frame);
            }
            let is_crlf = chunk[end] == b'\r' && chunk.get(end + 1) == Some(&b'\n');
            if chunk[end] == b'\r' && end + 1 == chunk.len() {
                self.after_cr = true;
            }
            chunk = &chunk[end + if is_crlf { 2 } else { 1 }..];
        }
        self.grow(chunk.len())?;
        self.line.extend_from_slice(chunk);
        Ok(())
    }

    /// Checks that the line and data held stay within the limit after `by` more bytes.
    fn grow(&mut self, by: usize) -> Result<(), FrameTooLarge> {
        let held = self.line.len() + self.data.len() + self.event.len();
        if held.saturating_add(by) > self.max_frame_bytes {
            Err(FrameTooLarge {
                limit: self.max_frame_bytes,
            })
        } else {
            Ok(())
        }
    }

    fn process_line(&mut self, line: &[u8]) -> Option<SseFrame> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line[0] == b':' {
            return None;
        }
        let line = String::from_utf8_lossy(line);
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line.as_ref(), ""),
        };
        match field {
            "event" => value.clone_into(&mut self.event),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => self.id = Some(value.to_owned()),
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseFrame> {
        let event = mem::take(&mut self.event);
        let id = self.id.take();
        if self.data.is_empty() {
            return None;
        }
        let mut data = mem::take(&mut self.data);
        data.pop();
        Some(SseFrame {
            event: if event.is_empty() {
                "message".to_owned()
            } else {
                event
            },
            data,
            id,
        })
    }
}

/// An event on the push stream.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// An accepted entry, from any member including the caller.
    Entry(Entry),
    /// Every entry up to this sequence number is durably stored.
    Durable(Seq),
}

impl Event {
    /// Decodes a push stream frame.
    ///
    /// Returns `Ok(None)` for event types this protocol doesn't define, which
    /// clients must ignore.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] if an `entry` or `durable` frame's data isn't
    /// valid base64 CBOR of the right shape, or an `entry` frame's `id`
    /// doesn't match the entry's sequence number.
    pub fn from_frame(frame: &SseFrame) -> Result<Option<Self>, DecodeError> {
        let decode = |data: &str| {
            BASE64
                .decode(data)
                .map_err(|err| DecodeError::with_source("invalid base64 event data", err))
        };
        match frame.event.as_str() {
            "entry" => {
                let entry: Entry = cbor::from_slice(&decode(&frame.data)?)?;
                let id = frame.id.as_deref().and_then(|id| id.parse::<Seq>().ok());
                if id != Some(entry.seq) {
                    return Err(DecodeError::new(format!(
                        "entry event id {:?} doesn't match its sequence number {}",
                        frame.id, entry.seq
                    )));
                }
                Ok(Some(Self::Entry(entry)))
            }
            "durable" => {
                let durable: Durable = cbor::from_slice(&decode(&frame.data)?)?;
                Ok(Some(Self::Durable(durable.through)))
            }
            _ => Ok(None),
        }
    }

    /// Encodes this event as one push stream frame, ending with a blank line.
    ///
    /// # Errors
    ///
    /// Returns [`cbor::EncodeError`] if encoding fails, which it doesn't for
    /// this crate's types.
    pub fn to_sse(&self) -> Result<String, cbor::EncodeError> {
        Ok(match self {
            Self::Entry(entry) => format!(
                "event: entry\nid: {}\ndata: {}\n\n",
                entry.seq,
                BASE64.encode(cbor::to_vec(entry)?)
            ),
            Self::Durable(through) => format!(
                "event: durable\ndata: {}\n\n",
                BASE64.encode(cbor::to_vec(&Durable { through: *through })?)
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use crate::ids::MemberId;
    use crate::testing::diag;

    fn frame(event: &str, data: &str, id: Option<&str>) -> SseFrame {
        SseFrame {
            event: event.into(),
            data: data.into(),
            id: id.map(Into::into),
        }
    }

    fn parse_all(chunks: &[&[u8]]) -> Vec<SseFrame> {
        let mut parser = SseParser::default();
        chunks
            .iter()
            .flat_map(|chunk| parser.feed(chunk).expect("within limit"))
            .collect()
    }

    #[test]
    fn parses_events_with_ids_and_comments() {
        let stream = b": keep-alive\n\nevent: entry\nid: 7\ndata: abc\n\n";

        assert_eq!(parse_all(&[stream]), [frame("entry", "abc", Some("7"))]);
    }

    #[test]
    fn joins_data_lines_and_defaults_the_event_type() {
        let stream = b"data: one\ndata:two\ndata\n\n";

        assert_eq!(parse_all(&[stream]), [frame("message", "one\ntwo\n", None)]);
    }

    #[test]
    fn accepts_every_line_ending_even_split_across_chunks() {
        let frames = parse_all(&[b"data: a\r", b"\n\r", b"\ndata: b\r\r", b"data: c\n", b"\n"]);

        assert_eq!(
            frames,
            [
                frame("message", "a", None),
                frame("message", "b", None),
                frame("message", "c", None)
            ]
        );
    }

    #[test]
    fn skips_a_leading_byte_order_mark_split_over_one_two_or_three_chunks() {
        let splits: [&[&[u8]]; 6] = [
            &[b"\xef\xbb\xbfdata: x\n\n"],
            &[b"\xef", b"\xbb\xbfdata: x\n\n"],
            &[b"\xef\xbb", b"\xbfdata: x\n\n"],
            &[b"\xef\xbb\xbf", b"data: x\n\n"],
            &[b"\xef", b"\xbb\xbf", b"data: x\n\n"],
            &[b"\xef", b"\xbb", b"\xbfdata: x\n\n"],
        ];

        for chunks in splits {
            assert_eq!(
                parse_all(chunks),
                [frame("message", "x", None)],
                "{chunks:?}"
            );
        }
    }

    #[test]
    fn only_the_first_byte_order_mark_is_skipped() {
        let frames = parse_all(&[b"\xef\xbb\xbf", b"\xef\xbb\xbfdata: x\n\ndata: y\n\n"]);

        assert_eq!(frames, [frame("message", "y", None)]);
    }

    #[test]
    fn keeps_a_partial_byte_order_mark_as_data() {
        let splits: [&[&[u8]]; 4] = [
            &[b"\xef\xbbdata: x\n\ndata: y\n\n"],
            &[b"\xef", b"\xbbdata: x\n\ndata: y\n\n"],
            &[b"\xef\xbb", b"data: x\n\ndata: y\n\n"],
            &[b"\xef", b"\xbb", b"d", b"ata: x\n\ndata: y\n\n"],
        ];

        for chunks in splits {
            assert_eq!(
                parse_all(chunks),
                [frame("message", "y", None)],
                "{chunks:?}"
            );
        }
    }

    #[test]
    fn short_first_chunks_are_parsed_as_data() {
        let frames = parse_all(&[b"d", b"a", b"ta: x\n", b"\n"]);

        assert_eq!(frames, [frame("message", "x", None)]);
    }

    #[test]
    fn a_stream_of_only_part_of_a_byte_order_mark_yields_no_frames() {
        let mut parser = SseParser::default();

        assert_eq!(parser.feed(b"\xef"), Ok(vec![]));
        assert_eq!(parser.feed(b"\xbb"), Ok(vec![]));
    }

    #[test]
    fn empty_chunks_change_nothing() {
        let frames = parse_all(&[b"", b"\xef", b"", b"\xbb\xbf", b"", b"data: x\n\n", b""]);

        assert_eq!(frames, [frame("message", "x", None)]);
    }

    #[test]
    fn frames_without_data_are_not_dispatched() {
        let frames = parse_all(&[b"event: entry\nid: 3\n\nevent: durable\ndata: z\n\n"]);

        assert_eq!(frames, [frame("durable", "z", None)]);
    }

    #[test]
    fn utf8_split_across_chunks_is_decoded_whole() {
        let text = "data: é\n\n".as_bytes();
        let (head, tail) = text.split_at(7);

        assert_eq!(parse_all(&[head, tail]), [frame("message", "é", None)]);
    }

    #[test]
    fn refuses_frames_over_the_limit() {
        let mut parser = SseParser::new(16);

        assert!(parser.feed(b"data: 0123456789").is_ok());
        assert!(parser.feed(b"0123456789").is_err());
    }

    #[test]
    fn keep_alive_comments_never_reach_the_limit() {
        let mut parser = SseParser::new(16);

        for _ in 0..100 {
            assert!(
                parser
                    .feed(b": keep-alive\n")
                    .expect("within limit")
                    .is_empty()
            );
        }
    }

    #[test]
    fn limit_counts_one_frame_at_a_time() {
        let mut parser = SseParser::new(16);

        for _ in 0..10 {
            assert_eq!(
                parser.feed(b"data: 01234\n\n").expect("within limit").len(),
                1
            );
        }
    }

    #[test]
    fn entry_and_durable_events_round_trip_through_frames() {
        let entry = Entry {
            seq: Seq::new(9).expect("non-zero"),
            kind: EntryKind::Log,
            member: MemberId::new("m1").expect("valid"),
            body: vec![1, 2, 3],
        };
        let events = [
            Event::Entry(entry),
            Event::Durable(Seq::new(9).expect("non-zero")),
        ];

        let text: String = events
            .iter()
            .map(|e| e.to_sse().expect("encodes"))
            .collect();
        let decoded: Vec<_> = parse_all(&[text.as_bytes()])
            .iter()
            .map(|f| Event::from_frame(f).expect("valid").expect("known type"))
            .collect();

        assert_eq!(decoded, events);
        assert!(!text.contains("event: durable\nid"));
    }

    #[test]
    fn durable_frames_decode_from_the_documented_encoding() {
        let data = BASE64.encode(diag(r#"{"through": 1042}"#));

        let event = Event::from_frame(&frame("durable", &data, None)).expect("valid");

        assert_eq!(
            event,
            Some(Event::Durable(Seq::new(1042).expect("non-zero")))
        );
    }

    #[test]
    fn entry_frames_with_a_mismatched_id_are_rejected() {
        let entry = Entry {
            seq: Seq::new(5).expect("non-zero"),
            kind: EntryKind::Log,
            member: MemberId::new("m1").expect("valid"),
            body: vec![],
        };
        let data = BASE64.encode(cbor::to_vec(&entry).expect("encodes"));

        assert!(Event::from_frame(&frame("entry", &data, Some("6"))).is_err());
        assert!(Event::from_frame(&frame("entry", &data, None)).is_err());
    }

    #[test]
    fn unknown_event_types_are_ignored() {
        assert!(matches!(
            Event::from_frame(&frame("future", "x", None)),
            Ok(None)
        ));
    }
}
