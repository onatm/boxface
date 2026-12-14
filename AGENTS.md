Boxface provides persistent development environments inside microVMs running on servers the user controls. A lightweight client, including a Linux tablet, creates an environment, connects to it, and uses native coding-agent CLIs; the environment keeps running when the client disconnects.

## Project Status

Boxface is written in Rust, in the Cargo workspace in `rust/`; see [`rust/README.md`](./rust/README.md). `images/` builds the VM images and the profile builder.

## Project Documentation

Consult docs only when relevant to the task:

- [Architecture](./docs/ARCHITECTURE.md) - system design, boundaries, data flow, metadata model
- [Roadmap](./docs/ROADMAP.md) - outcomes, horizons, and what is deliberately not prioritized
- [Design Docs](./docs/designs/) - canonical component design docs
- [Feature Docs](./docs/features/) - feature behavior and product decisions
- Research Docs (`docs/research/`) - spike and measurement results, named `YYYY-MM-<topic>.md`; create the directory with the first result
- Rust docs (`rust/docs/`) - the Rust version's [philosophy](./rust/docs/philosophy.md), [guest protocol](./rust/docs/guest-protocol.md) and [configuration](./rust/docs/configuration.md)

## Operating Principles

### Think Before Coding

- State assumptions explicitly; if uncertain or unclear, ask.
- If multiple interpretations exist, present options/tradeoffs instead of choosing silently.
- Prefer the simplest viable approach and push back on unnecessary complexity.

### Simplicity First

- Implement the minimum that solves the request.
- Do not add unrequested features, abstractions, configurability, or speculative error handling.
- If a simpler solution exists (e.g., 50 lines instead of 200), choose it.

### Surgical Changes

- Touch only requested scope; do not refactor/reformat adjacent code.
- Match existing style.
- If you see unrelated dead code, mention it; do not remove it unless asked.
- Remove only orphans created by your changes (unused imports/vars/functions).
- Every changed line should map directly to the request.

### Goal-Driven Execution

- Define explicit success criteria and verify them.
- Convert requests into testable outcomes:
  - "Add validation": "Write tests for invalid inputs, then make them pass"
  - "Fix the bug": "Write a test that reproduces it, then make it pass"
  - "Refactor X": "Ensure tests pass before and after"
- For multi-step work, use a short plan: `1) step -> verify`.
- Weak goals ("make it work") need clarification.

## Planning and Research

- Use Context7 for official documentation and Exa for discovery/recency.
- `librarian`: external library research; keep guidance tech-agnostic unless the user specifies a stack.
- `architect`: planning and architecture guidance; may delegate deep external research to `librarian`.
- `scribbler`: maintain docs (design docs, feature docs, READMEs, and architecture).
- `ui-ux-reviewer`: review UI/UX for usability, accessibility, and consistency.

## Development Workflow

### Task Commands

`Taskfile.yaml` is the source of truth for build, test, and lint commands.

- `task rust:lint` - `cargo fmt --check`, clippy and rustdoc on the Rust workspace, warnings as errors
- `task rust:test` - the Rust workspace's tests
- `task rust:guest` - the guest agent as a static Linux binary, for images (`BOXFACE_GUEST`)
- `rust/deploy/install.sh` - installs or upgrades Boxface on a host, as root; see [`rust/docs/install.md`](./rust/docs/install.md)
- `boxface-acceptance` - the acceptance suite, as root on an installed host; see [Checking it](./rust/docs/install.md#checking-it)

### Rust

- Read [`rust/docs/philosophy.md`](./rust/docs/philosophy.md) before changing the Rust code; check a change against its questions.
- Composition over configuration over convention: an app composes pieces; binaries read a file whose keys map onto that composition; nothing is assumed, and missing values stop startup.
- Idiomatic Rust: states as enums carrying their data, `Option` for absence, a typed error per crate, newtypes for ids. `unwrap`, `expect` and `panic!` are denied outside tests.
- Every public item has docs; a crate's `lib.rs` says what it is and links the guide in `rust/docs/` that covers it, and its `README.md` does the same.
- A crate is added in the phase that fills it, not before.

### Post-Implementation Checklist

After implementing any feature or component:
- [ ] Run relevant tests/lint/build commands
- [ ] Record feasibility and measurement results in `docs/research/`
- [ ] Update docs when contracts, state, workflow, or behavior changes
- [ ] Move a validated proposal in [Architecture](./docs/ARCHITECTURE.md#decision-status) from proposed to decided

### Code Style and Component Boundaries

- Follow existing conventions and libraries; do not add comments unless asked.
- Prefer editing existing files; create docs only when asked.
- The API never executes client-supplied privileged commands; only the host worker performs privileged host operations, from validated structured specifications.
- Guests never reach the management plane, other guests, or the host Docker socket.
- Never bake credentials, host keys, or machine IDs into images, and never write secret values to logs or metadata.
- Do not weaken the managed-baseline guarantee to make a workload pass; raise it as an explicit design decision.
