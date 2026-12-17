# Clients reach blobs through the relay, not a storage API

`slashfs-protocol` has no storage API, no storage keys and no OpenDAL dependency; this supersedes ADR 0002. A relay holds no accounts and stores blobs on a storage backend of its choosing, some of which, such as BNB Greenfield, don't speak S3, so clients read and write blobs through the relay's own blob API and the relay checks every call against the caller's role. Handing clients short-lived S3 keys needed a code path per storage system and a second place to enforce roles and revocation.
