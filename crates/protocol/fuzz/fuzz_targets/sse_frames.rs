//! Feeds arbitrary bytes to the push stream parser, whole and split into
//! chunks, and checks that the split doesn't change the frames. Every frame
//! is also decoded as a push stream event.

#![no_main]

use libfuzzer_sys::fuzz_target;
use slashfs_protocol::Event;
use slashfs_protocol::sse::{SseFrame, SseParser};

const LIMIT: usize = 64 * 1024;

fn parse(chunks: &[&[u8]]) -> Option<Vec<SseFrame>> {
    let mut parser = SseParser::new(LIMIT);
    let mut frames = Vec::new();
    for chunk in chunks {
        frames.extend(parser.feed(chunk).ok()?);
    }
    Some(frames)
}

fuzz_target!(|data: &[u8]| {
    let Some((&seed, stream)) = data.split_first() else {
        return;
    };
    let whole = parse(&[stream]);

    let step = usize::from(seed % 16) + 1;
    let pieces: Vec<&[u8]> = stream.chunks(step).collect();
    let split = parse(&pieces);

    assert_eq!(whole, split);
    for frame in whole.iter().flatten() {
        let _ = Event::from_frame(frame);
    }
});
