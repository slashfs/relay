# slashfs relay

The open protocol and server behind slashfs, an end-to-end encrypted drive for people and AI agents.

A relay carries a drive's changes between members' machines, checks owner-signed capabilities and revocations, and stores encrypted blobs on a storage backend. It holds no accounts. It can't read files, forge changes, add a reader, or tell who owns a drive, and every entry comes with a signed receipt so a relay that hides or rewrites history gets caught.

This repo holds:

- the protocol spec (`docs/protocol/v1.md`);
- `slashfs-protocol`, the wire types and client, published for relays and SDKs (`crates/protocol`);
- `relay-mock`, an in-process mock relay for tests here and in SDKs (`crates/relay-mock`);
- the relay server, `slashfs-relay` (to come);
- `relay-test`, the conformance suite any relay must pass (`crates/relay-test`).

The SDK and the mountable app are in [slashfs/client](https://github.com/slashfs/client).

**Status:** early. The protocol is being written; drives, entries and the push stream work against `relay-mock`.

## Build

```sh
cargo build --workspace
cargo test --workspace
```

## License

Apache-2.0. Contributions are accepted under the [Developer Certificate of Origin](https://developercertificate.org).
