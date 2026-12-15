# Security

What Boxface protects, from whom, and where it stops. [Philosophy](philosophy.md#the-host-is-trusted-the-guest-is-not) gives the rule; this page gives the pieces.

## Who is trusted

- **The host's administrator** is trusted with everything. Data disks are plain files on the host, and the secrets key is a file next to the database: VMs keep guests from the host, not the host from guests.
- **The owner** is trusted with their own environments, and, as the admin, with the host's images and aliases. [Who may do what](lifecycle.md#who-may-do-what) and the [API's identities](api.md) say how a request is tied to one.
- **A guest**, and whatever runs in it, is not trusted. What comes from a guest is data to the host, never instructions.

## Processes

| Process | Runs as | Does |
| --- | --- | --- |
| `boxface-worker` | root | everything privileged, and only from the server's structured calls: VMs, taps, nftables, disks, builds |
| `boxface` | `boxface` | the API, the database, the secrets; it reaches the worker through the worker's socket, and each running guest agent through its vsock socket, as a member of `guest.group` |
| Firecracker, one per VM | `boxface-vm`, with the `kvm` group | the VM, in a transient systemd unit with `UMask=0007` and `MemoryMax` at the VM's memory plus the worker's overhead. Firecracker's jailer isn't used |
| the guest agent | `dev`, in the guest | what the API asks of the guest: commands, files, terminals, ports |

## The network

Each VM has its own tap and a `/30` from the worker's pool. The worker's nftables table:

- drops a connection a guest opens to the host, so a guest can't reach the API, the worker or any host service;
- drops traffic between guests;
- drops traffic from guests to private ranges (`10/8`, `172.16/12`, `192.168/16`), Tailscale's (`100.64/10`, `fd7a:115c:a1e0::/48`) and link-local, so a guest can't reach the LAN, the tailnet or a cloud's metadata service;
- drops connections into guests: nothing on the host, the LAN or another guest opens one;
- lets guests out to the internet, masqueraded.

A guest's ports and sshd are reached only through the API, which checks the caller first: `boxfacectl connect`, port forwards and `ssh-proxy` all go that way. Build VMs are behind the same rules.

The API refuses what another site's page sends, WebSocket handshakes included ([other sites](api.md#other-sites)). Its identities trust how a request came, such as the login tailscaled vouches for, so a page elsewhere, open in the owner's browser, could otherwise act as the owner.

## Secrets

- **Stored sealed.** Each value is encrypted with the server's key, bound to its owner and variable ([secrets](secrets.md)), and entered only on the server's secrets page, never through the API or `boxfacectl`.
- **Given at run time.** The server gives a running environment its owner's secrets through the guest agent, held in its memory; nothing is written in the guest. A secret scoped to some commands reaches only them, but once in a process's environment it is readable by other processes of `dev`'s. Removing or changing a secret doesn't reach processes already running.
- **Never in builds or images.** A profile build gets the flake, the profile's packages or module, and a public dotfiles URL and ref, nothing else; images are refused with keys in them ([the contract](images.md#the-contract)).
- **The host's credentials never enter a guest.** Model keys an app holds stay with the app: [an agent in a VM](manifatura.md) runs its tools in the VM and keeps its keys outside.

An agent's own sign-in, such as Claude Code's or Codex's, is made in the environment and kept in its home, in the agent's own files, so a copy of a data disk carries it.
