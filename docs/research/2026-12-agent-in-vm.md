# An Agent in a VM

**Date:** 2026-12-12

**Result:** Pass: an agent on a laptop fixed a failing test in a VM on the test droplet, and its key did not reach the VM

**Program:** `rust/crates/boxface-manifatura/examples/agent-in-vm.rs`, on a Mac, against the droplet VM's vsock socket forwarded with `ssh -L`

---

## Summary

Phase 2's exit. An agent built with manifatura ran on a Mac, with manifatura's file tools and `exec_command` on `boxface-manifatura`'s `VmEnv`. Every read, write and command went through the VM's guest agent: over SSH to the droplet in London, then over vsock into the VM. Given a crate whose test failed, it found the bug, patched it and ran `cargo test`. `cargo test`, run again outside the agent, passed. The model's key was then looked for in the VM and not found; the check finds a planted value in a file or in a running process's environment.

The run also showed two things about the example:

- **The model wasn't told where its workspace was.** In one of two runs, Claude Haiku 5.5 searched the VM for the crate (`/workspace`, `/mnt/data/home`, an older project in `/home/dev/project`) before settling on the right copy; in the other it went straight to it. The example's instructions now name the workspace.
- **The key check was slow and grew with every run.** It read files one at a time, a round trip each, and each run's workspace was left in the VM for the next check to read: three runs took 63, 69 and 73 s, printing nothing, which looked like a hang. Files are now read 16 at a time (19 s for the same 31 MB), the check reports what it reads, and each run's directory is removed after the check.

The same `VmEnv` passes manifatura's `EnvChecks` against this VM: 25 checks, the 4 skipped being those for envs without commands, terminals or spawn, and for local ones. That took 3.9 s run on the droplet and 9.4 s from the Mac.

## Environment

| Item | Value |
|---|---|
| Host | The droplet and environment of [Guest Agent: First Boot](2026-12-guest-agent.md): DigitalOcean, 2 vCPU, nested KVM, Firecracker v1.17.0, guest agent revision 1 as `dev` |
| Agent | `agent-in-vm`, built with Rust 1.99 on an Apple Silicon Mac, manifatura 0.12.0 from crates.io |
| Model | `anthropic/claude-haiku-5.5` through OpenRouter (`OPENROUTER_API_KEY`, manifatura's `providers::from_env`) |
| Connection | The VM's `vsock.sock` forwarded to the Mac with `ssh -N -L`, guest agent port 1026 |

## The run

The crate is a `count_words` that splits on `' '`, with a test for runs of whitespace, tabs, newlines and the empty string. `cargo test` exited 101 before the agent ran.

| Tool call | What | Calls | Average |
|---|---|---|---|
| `exec_command` | Looking for the crate around the VM and comparing copies (`ls`, `cat`, `diff -r`), then `cargo test` before and after | 6 | 1028 ms |
| `apply_patch` | `split(' ')` → `split_whitespace()` | 1 | 152 ms |

This is the run that looked around; the agent took 17.4 s. The time per call includes the round trips from the Mac to London and the command itself: `cargo test` builds the crate, and `diff -r` walks two trees. The agent left the test unchanged, and `cargo test` run afterwards by the example exited 0.

An earlier run with the same model went straight to the workspace: four calls in 7.1 s, `exec_command` averaging 463 ms and `apply_patch` 118 ms. A run before both, through a ChatGPT sign-in the example no longer offers, did the same in four calls and 17.3 s.

## The credential check

After the agent finished, the example read back from the VM, and searched on the Mac:

- the environment and command line of every process `dev` can read (91 processes);
- every file under `/home/dev` and `/tmp`, without following links (487 files, 10 MB, in 13.6 s).

`OPENROUTER_API_KEY` was not found. In the earlier ChatGPT run, none of the sign-in's `access_token`, `id_token` and `refresh_token` was found either.

The check was tested with a made-up key first (the provider refused it with 401, so the agent did not run):

| Planted in the VM | Result |
|---|---|
| Nothing | not found, exit 0 |
| A file in `/home/dev` | found in that file, exit 1 |
| The environment of a running `sleep` | found in the process environments, exit 1 |

## Conclusions

- The split holds: the agent, its model connection and its credentials stay outside, and the VM sees only file and command calls. Nothing in the guest protocol carries a credential, and the runs confirm none arrived by another way.
- A remote tool call costs a few hundred milliseconds here, most of it the network; the model's time still dominates a turn. Anything that walks many files one call at a time pays a round trip per file, as the key check did: `grep` and `glob` do the same for an env that isn't local, and are worth measuring on a larger repository.
- An agent in a VM needs its workspace named. Locally it would start where it was run; in a VM with other directories it may look around.
