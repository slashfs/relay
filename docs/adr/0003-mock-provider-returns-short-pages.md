# The test mock provider returns short pages on purpose

The in-process mock provider in `crates/provider-mock` answers `GET …/entries` by scanning a window of `limit` entries and then filtering it by `kind`. A filtered page can come back short, or empty, while `next` is still set. The Provider API allows this, and real providers do it when they filter after reading. The mock does it so that client paging bugs, such as stopping at the first short page, fail in tests rather than against a real provider.

## Considered Options

- **Filter first, then fill the page.** Simpler, but it hides the paging case most likely to break clients.
