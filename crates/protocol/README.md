# slashfs-protocol

Wire types and client for the slashfs relay protocol v1, the open contract
between slashfs apps and a relay. The protocol itself is specified in
[`docs/protocol/v1.md`](https://github.com/slashfs/relay/blob/main/docs/protocol/v1.md).

- Types for every request and response, encoded as CBOR. Relays can use them
  for their side of the protocol.
- A client for discovery, drives, entries and the Server-Sent Events push
  stream, which resumes with `Last-Event-ID` after a dropped connection.
- An incremental Server-Sent Events parser.

The crate treats entry bodies as opaque bytes. Encryption and signing happen
in the layers above it.

## Testing

`cargo test -p slashfs-protocol` runs the client against `relay-mock`, an
in-process mock relay. The CBOR and SSE parsers have `cargo-fuzz` targets:

```sh
cd crates/protocol
cargo +nightly fuzz run cbor_bodies
cargo +nightly fuzz run sse_frames
```
