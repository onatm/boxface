# An agent in a VM: boxface-manifatura

`boxface-manifatura` lets an agent built with [manifatura](https://github.com/onatm/manifatura) work in a Boxface VM. It is the one crate in Boxface that knows about manifatura; nothing else in Boxface depends on it, and Boxface's guest protocol has no call made for it.

## `VmEnv`

manifatura's tools never touch files or start processes themselves: they go through an `Env`. `VmEnv` is an `Env` whose files and commands are a VM's, through its [guest agent](guest-agent.md). The agent's file tools and `exec_command` run unchanged; every read, write and command happens in the VM. The agent itself, its model and its keys stay on the machine it runs on.

```rust
use boxface_client::{Guest, connect};
use boxface_manifatura::VmEnv;
use boxface_proto::GuestPath;

let channel = connect::firecracker(vsock_socket, 1026, &options).await?;
let env = VmEnv::new(
    Guest::new(channel),
    GuestPath::try_from("/home/dev/project")?,
    GuestPath::try_from("/home/dev/.cache/agent")?,
)
.await?;
let runtime = Runtime::builder().provider(provider).env(env).build();
```

`VmEnv::new` takes the connection, the workspace and the scratch directory, all required: nothing is assumed about the guest's layout. Both directories should exist. It asks the guest agent who it runs as, for `describe`, which also checks that it answers. Clones share the connection, and `guest()` gives the client for what `Env` doesn't cover, such as background processes and ports.

## What it promises

`VmEnv` passes manifatura's `EnvChecks` with every check on: commands, terminals, programs over pipes, and links. CI runs them against the guest agent on a Unix socket (`boxface-testing`), and the `env_checks` example runs them against a real VM (below).

| `Env` | In the VM |
| --- | --- |
| `cwd`, `temp_dir` | the paths given to `new` |
| `is_local` | `false`: `grep` and `glob` walk the workspace through `list` and `read` |
| `exec` | `Process.Exec`. Output goes to the spec's files in the VM. `stdin` is written and then closed, beside the command, so one that never reads its input can't hold anything up. A `tty` spec runs in a terminal, and `take_input` types into it |
| `exec` with `unsandboxed` | runs in the VM like any other command: the VM is the sandbox, and there is nowhere else to run |
| `spawn` | `Process.Spawn`, with its output split into stdout and stderr pipes, and a stdin pipe whose end closes the program's stdin |
| `read`, `read_range`, `read_tail` | `Files.Read` and `Files.ReadTail`: only the part asked for crosses the connection, with the file's length |
| `write`, `stat`, `list`, `remove` | the guest agent's `Files` calls; `stat` follows links and `list` doesn't |

**Commands get the guest's environment.** The guest agent gives every command the environment it runs with (on an image, `/etc/environment`), plus the variables a spec names. Nothing from the machine the agent runs on reaches the VM that way, so a model key stays out of it.

**Waiting is safe to cancel.** A caller that waits a little at a time, to report a command's progress, can give up waiting without stopping the command. Dropping the process stops it, and everything it started: the guest agent kills its process group. `kill` and `interrupt` signal that group.

**Errors keep their meaning.** A guest agent's error becomes the `io::Error` an `Env` gives: `NotFound`, `AlreadyExists`, `PermissionDenied`, `InvalidInput` and `Unsupported` as they are; a lost connection is `NotConnected`. Everything else is `Other`, with the guest agent's message.

## Checking a VM

`env_checks` runs `EnvChecks` against a running VM, through its vsock socket, as a user that may connect to it (root, on a Boxface host). Each check gets a fresh directory under `/tmp/boxface-env-checks` in the VM:

```sh
cargo run --release -p boxface-manifatura --example env_checks -- /var/lib/boxface/environments/<id>/vsock.sock 1026
```

## An agent fixing a test in a VM

`agent-in-vm` puts it together. It writes a small Rust crate with a failing test into a fresh workspace in the VM, and asks an agent, with manifatura's file tools and `exec_command` on `VmEnv`, to fix it. It then runs `cargo test` in the VM itself to confirm the fix. The model comes from `MANIFATURA_MODEL`: `chatgpt/…` runs on a ChatGPT plan, with the saved sign-in of the app `CHATGPT_SIGN_IN` names, and anything else on a provider `providers::from_env` knows. The sign-in and keys stay on the machine the example runs on:

```sh
ssh -N -o StreamLocalBindUnlink=yes -L /tmp/vm.sock:/var/lib/boxface/environments/<id>/vsock.sock root@<host>
CHATGPT_SIGN_IN=rho MANIFATURA_MODEL=chatgpt/gpt-6.3-astra \
  cargo run --release -p boxface-manifatura --example agent-in-vm -- /tmp/vm.sock 1026
```

Afterwards, whether the agent succeeded or not, the sign-in's tokens and every provider key set on this machine are looked for in the VM: in the environment and command line of every process the guest agent's user can read, and in every file under its home and `/tmp`. What is searched is read back and searched outside the VM, so the key never enters it for the search either. The example exits non-zero if the test still fails or a key is found.
