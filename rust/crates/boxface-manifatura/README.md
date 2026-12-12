# boxface-manifatura

[manifatura](https://github.com/onatm/manifatura)'s `Env` on a Boxface VM. `VmEnv` reads, writes and runs commands in a VM through its guest agent, so an agent built with manifatura works in the VM with its tools unchanged, while the agent, its model and its keys stay where it runs. It passes manifatura's `EnvChecks` with every check on.

This is the one crate in Boxface that knows about manifatura; nothing else depends on it.

- [An agent in a VM](../../docs/manifatura.md)
- [The guest agent and its client](../../docs/guest-agent.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).
