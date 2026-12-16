# slashfs-api

Types and client for the slashfs Provider API v1, the open contract between
the slashfs client and a provider. The API itself is specified in
[`docs/provider-api/v1.md`](https://github.com/slashfs/relay/blob/main/docs/provider-api/v1.md).

- Types for every sync API request and response, encoded as CBOR. Providers
  can use them for their side of the API.
- A client for discovery, drives, members, storage sessions, entries and the
  Server-Sent Events push stream, which resumes with `Last-Event-ID` after a
  dropped connection.
- Storage API access through [OpenDAL](https://opendal.apache.org), with
  storage keys renewed before they expire.
- An incremental Server-Sent Events parser.

The crate treats entry bodies and objects as opaque bytes. Encryption and
signing happen in the layers above it.

## Testing

`cargo test -p slashfs-api` runs the client against an in-process mock
provider. The CBOR and SSE parsers have `cargo-fuzz` targets:

```sh
cd crates/api
cargo +nightly fuzz run cbor_bodies
cargo +nightly fuzz run sse_frames
```
