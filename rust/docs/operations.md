# Running a host

Where an installed host keeps things, where to look when something goes wrong, and what to do after a reboot. [Installing](install.md) sets it up.

## Where things are

| What | Where |
| --- | --- |
| Configuration | `/etc/boxface`: `boxface.toml`, `worker.toml` and the flake lock ([configuration](configuration.md)) |
| The database | `/var/lib/boxface/server/boxface.db` (SQLite), the server's |
| The secrets key | `/var/lib/boxface/server/secrets.key`. Without it no secret can be opened: back it up apart from the database |
| Images | `/var/lib/boxface/images/<digest>/`; staged imports in `/var/lib/boxface/imports/` |
| The builder | `/var/lib/boxface/builder/` |
| The worker's state | `/var/lib/boxface/worker`: `environments/<id>/` for each running VM (its network slot, Firecracker's configuration and sockets, `guest/vsock.sock`), `disks/<id>.ext4`, `profiles/`, and `builds/` with each owner's Nix cache |
| Sockets | the API at `/run/boxface/api.sock`, the worker's at `/run/boxface-worker/worker.sock` |
| The firewall | the nftables table the worker's `network.nft_table` names, which it replaces at start |

## Logs

```sh
journalctl -u boxface -u boxface-worker      # the server and the worker
journalctl -u boxface-vm-<environment id>    # a VM's console
journalctl -u 'boxface-build-*'              # profile builds
```

A guest's own journal is kept in memory and goes when it stops. An operation's steps, and the error of one that failed, are in `boxfacectl operation ID`; [the audit log](lifecycle.md#the-audit-log) records every operation.

## Restarts

- **The server or the worker** can restart at any time: operations pick up where they were, VMs keep running through a worker restart, and nothing is made twice ([running operations](lifecycle.md#running-operations)). `boxface-acceptance` checks this ([checking it](install.md#checking-it)).
- **The host.** A reboot ends every VM, since their units are transient. The server then finds them gone, marks them stopped, and starts none: start them again with `boxfacectl start`. Data disks are untouched.

## Disks and backups

A stop keeps the data disk, and so does a delete unless it purges. A stop and a delete remove the environment's tap and directory; a purge removes `disks/<id>.ext4`. Records stay in the database, marked deleted.

Boxface has no backup command yet. To copy an environment's disk, stop it, then copy `disks/<id>.ext4`, sparse (`cp --sparse=always`). Keep the copy as you would the environment: it holds the home, and the agents' sign-ins in it.

An environment's address may change at each start: its network is removed at stop, and the next start takes the lowest free `/30`.
