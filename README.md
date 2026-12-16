# slashfs relay

The open protocol and server behind slashfs, an end-to-end encrypted drive for people and AI agents.

A relay carries a drive's changes between members' machines, checks owner-signed capabilities and revocations, and stores encrypted blobs on a storage backend. It holds no accounts. It can't read files, forge changes, add a reader, or tell who owns a drive, and every entry comes with a signed receipt so a relay that hides or rewrites history gets caught.

This repo holds:

- the protocol spec (`docs/`);
- the wire types and client, published for relays and SDKs (`crates/api`, to become `slashfs-protocol`);
- the relay server, starting from the in-process mock (`crates/provider-mock`);
- the conformance suite any relay must pass (`crates/provider-test`).

The SDK and the mountable app are in [slashfs/client](https://github.com/slashfs/client).

**Status:** early. The code is being moved from the earlier Provider API to the relay protocol.

## Build

```sh
cargo build --workspace
cargo test --workspace
```

## License

Apache-2.0. Contributions are accepted under the [Developer Certificate of Origin](https://developercertificate.org).
