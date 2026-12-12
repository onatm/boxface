# boxface-testing

Test helpers for Boxface. `GuestHarness` serves the [guest agent](../../docs/guest-agent.md) on a Unix socket in a temporary directory and connects a `boxface-client` `Guest` to it, so code that talks to a guest agent is tested on any machine, without a VM. The guest agent runs as the user running the tests, and the temporary directory is a place of its own for files.

```rust
use boxface_testing::GuestHarness;

let harness = GuestHarness::start().await?;
let file = harness.path("notes.txt")?;
harness.guest().write(&file, b"hello").await?;
```

- [The guest agent and its client](../../docs/guest-agent.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).
