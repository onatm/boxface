# Changelog

All notable changes to `boxface-proto` are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/). Its version is its own: [versions](../../docs/crates.md#versions).

## [Unreleased]

### Added

- `FromStr` for `GuestPath`, `TerminalName` and `CommandName`, beside their `TryFrom<&str>`.

## [0.2.0]

First release on crates.io.

### Added

- The guest protocol: the `Agent`, `Process`, `Files`, `Ports`, `Terminals` and `Credentials` gRPC services over vsock, generated with `protox` (no `protoc`), and values checked as they come off the wire.

[Unreleased]: https://github.com/onatm/boxface/compare/boxface-proto-v0.2.0...HEAD
[0.2.0]: https://github.com/onatm/boxface/releases/tag/boxface-proto-v0.2.0
