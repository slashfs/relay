# Storage gets its HTTP client and executor from `slashfs-api`, not from OpenDAL's defaults

Each storage `Operator` is given its own HTTP transport, built on the sync API's `reqwest` client, and its own Tokio executor through an `OperationContext`. OpenDAL's default features stay off. Storage then shares the sync API's connections and its TLS 1.3 minimum, and `slashfs-api`, a library other providers depend on, sets no process-wide defaults and runs no constructor before `main`.

## Considered Options

- **OpenDAL's default features and `install_default`.** Less code, but a process-wide HTTP client with its own TLS settings, installed by a constructor in every program that links the crate.
