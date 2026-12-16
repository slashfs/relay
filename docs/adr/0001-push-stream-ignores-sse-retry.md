# The push stream ignores the SSE `retry:` field

`EventStream` waits between reconnects by its own backoff (250 ms, doubling up to 30 s), or by the provider's `Retry-After` when that is longer, and ignores any `retry:` field in the stream. The Provider API already defines `Retry-After` for every endpoint, so one retry mechanism covers the stream too, and a provider can't make clients reconnect in a tight loop, or go quiet for hours, with an odd `retry:` value.

## Considered Options

- **Honour `retry:`, as the Server-Sent Events standard suggests.** A second, stream-only way for the provider to set reconnect timing, with no lower or upper bound.
