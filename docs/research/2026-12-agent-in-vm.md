# An Agent in a VM

**Date:** 2026-12-12

**Result:** Pass: an agent on a laptop fixed a failing test in a VM on the test droplet, and no credential reached the VM

**Program:** `rust/crates/boxface-manifatura/examples/agent-in-vm.rs`, on a Mac, against the droplet VM's vsock socket forwarded with `ssh -L`

---

## Summary

Phase 2's exit. An agent built with manifatura ran on a Mac, on a ChatGPT plan, with manifatura's file tools and `exec_command` on `boxface-manifatura`'s `VmEnv`. Every read, write and command went through the VM's guest agent: over SSH to the droplet in London, then over vsock into the VM. Given a crate whose test failed, it read the code, found the bug, patched it and ran `cargo test`, in 17.3 s and four tool calls. `cargo test`, run again outside the agent, passed. The sign-in's three tokens were then looked for in the VM and none was found; the check finds a planted value in a file or in a running process's environment.

The same `VmEnv` passes manifatura's `EnvChecks` against this VM: 25 checks, the 4 skipped being those for envs without commands, terminals or spawn, and for local ones. That took 3.9 s run on the droplet and 9.4 s from the Mac.

## Environment

| Item | Value |
|---|---|
| Host | The droplet and environment of [Guest Agent: First Boot](2026-12-guest-agent.md): DigitalOcean, 2 vCPU, nested KVM, Firecracker v1.17.0, guest agent revision 1 as `dev` |
| Agent | `agent-in-vm`, built with Rust 1.99 on an Apple Silicon Mac, manifatura 0.12.0 from crates.io |
| Model | `gpt-6.3-astra` on a ChatGPT plan, through manifatura's `auth::openai::SignIn` (rho's saved sign-in) and the Responses API |
| Connection | The VM's `vsock.sock` forwarded to the Mac with `ssh -N -L`, guest agent port 1026 |

## The run

The crate is a `count_words` that splits on `' '`, with a test for runs of whitespace, tabs, newlines and the empty string. `cargo test` exited 101 before the agent ran.

| Tool call | What | Calls | Average |
|---|---|---|---|
| `exec_command` | `ls`, `git status`, `cat` the sources, `cargo test` twice | 3 | 507 ms |
| `apply_patch` | `split(' ')` → `split_whitespace()` | 1 | 94 ms |

The time per call includes the round trips from the Mac to London and the command itself (`cargo test` builds the crate). The agent left the test unchanged and reported its passing output. `cargo test` run afterwards by the example exited 0.

## The credential check

After the agent finished, the example read back from the VM, and searched on the Mac:

- the environment and command line of every process `dev` can read (88 processes);
- every file under `/home/dev` and `/tmp` (478 files, 10 MB), without following links.

It looked for the sign-in's `access_token`, `id_token` and `refresh_token`, as saved before and after the run, and for any of `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` and `OPENROUTER_API_KEY` set on the Mac (none was). None was found.

The check was tested with a made-up key first, given as `ANTHROPIC_API_KEY` (the provider refused it with 401, so the agent did not run):

| Planted in the VM | Result |
|---|---|
| Nothing | not found, exit 0 |
| A file in `/home/dev` | found in that file, exit 1 |
| The environment of a running `sleep` | found in the process environments, exit 1 |

## Conclusions

- The split holds: the agent, its model connection and its credentials stay outside, and the VM sees only file and command calls. Nothing in the guest protocol carries a credential, and the run confirms none arrived by another way.
- Remote tool calls cost hundreds of milliseconds here, most of it the network. That was not noticeable next to the model's time in this run or in rho's hands-on use. Searches over many files (`grep`, `glob`, which walk the tree through `list` and `read` for an env that isn't local) are where it would show, and are worth measuring on a larger repository.
