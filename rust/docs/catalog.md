# The catalog

An environment is made from an image, given resources, and created by name. `boxface-catalog` holds what those choices are made from: the host's images, the aliases that name them, and each owner's profiles and templates. Core takes ids as given; the catalog is what an app asks first, to turn a request into them.

## Images

An `Image` is a kernel and a root filesystem in the worker's images directory. Its `ImageId` is its digest: `sha256:` and the hash of each file's name, a newline, and its contents, in order (`vmlinux`, then `rootfs.ext4`), as Go's Boxface hashes them. Its directory is named by the hex digits. As Docker's image ids and Incus's fingerprints are, an id is what the image holds: two images with the same files are one, and every host gives them the same id.

Images are the host's, so changing them takes an `Admin`: a principal the app trusts with the host, as `boxface-api` makes one for a caller whose authority is `Admin`. Anyone may list them.

- **Import.** An admin stages a directory with `vmlinux` and `rootfs.ext4` in the worker's imports directory, named by an `ImportSource` (a lowercase letter or digit, then up to 63 lowercase letters, digits, dots, underscores and hyphens), and imports it. The worker copies it in, hashing as it goes, and renames the copy to its digest, unless the host has it; then the image is returned as `Added::Existing`. The staged directory is left, as `docker load` and `incus image import` leave their input, for whoever staged it to remove. An import that failed after the worker copied the files in is finished by importing them again.
- **Remove.** An image is kept while an alias points to it or an environment that isn't deleted uses it; the error names them. Removing one removed before succeeds again and removes its files, so a retry after the worker failed finishes the job. A removed image's record stays, since deleted environments name it; importing the same files later brings it back, with the same id.

The worker runs as root and an admin stages images as another user, so the worker never trusts the staged files' paths or owners: each file is opened without following a link, must be a regular file with one link, and is copied into a directory root makes. Whoever staged the files can't change the image afterwards, and a link can't point the worker at another file.

## Aliases

An `ImageAlias`, such as `main`, names an image: a lowercase letter, then up to 62 lowercase letters, digits and hyphens. An admin points one at an image, which makes it or moves it; environments made through it before keep the image they were made with, as a Docker container keeps its image's id when a tag moves. An `ImageRef` names an image either way: as text, `sha256:` and a digest is an id, and anything else an alias, which has no `:`.

## Profiles

A profile is what an environment's home holds beyond its image: packages, or a Home Manager module, built into a profile drive mounted read-only at `/nix`. Profiles are their owner's, by `ProfileName`, and no owner sees another's.

A `ProfileSpec` says what to build, checked as Go's Boxface checks it:

- `home`: `{"packages": [...]}`, nixpkgs attribute names such as `ripgrep` or `python3Packages.requests` (at most 300, sorted and each kept once), or `{"module": "..."}`, a Home Manager module of at most 64 KiB, which lists its own packages. Every profile has `git` and `tmux`, which the guest uses.
- `unfree`: `"refused"` or `"allowed"`, always stated.
- `dotfiles`, if any: a public `https` repository, without credentials, a query or a fragment, and a branch, tag or commit (the repository's default branch if left out), rendered into the home with chezmoi.

Saving a spec to a profile adds a `Revision`, numbered from 1, which never changes; saving the one the latest revision has adds nothing (`Saved::Unchanged`, `200`). Each revision builds a profile drive. A `FlakeLock`, which the app reads from a file, pins nixpkgs and Home Manager, and the catalog generates the flake from it and the spec. The drive's `ProfileDriveId` is the hash of what it is built from: the owner, whose build cache it uses, the flake's files, and the dotfiles. So revisions that would build the same drive share it: going back to an earlier spec is ready at once, and a new lock, or a change to the flake Boxface generates, is a new drive. The worker checks that a drive's id is the hash of what it is asked to build from, so a catalog and a worker that hash differently fail at once.

A drive is `Pending`, `Building`, `Ready` (with Home Manager's generation, its size, the dotfiles commit, and its log's end), `Failed` (with the error and the log's end) or `Pruned`. Saving a spec whose drive failed or was pruned builds it again.

A create that names a profile gets the drive of its latest revision that is ready, looked up when it is sent: `409 profile_not_ready` if none is. The environment records the drive.

A profile is kept while a template names it; removing it removes its revisions, and environments made with it keep their drive.

### The builder

`Catalog::builder(limits)` makes a `Builder`, which builds drives one at a time in a builder VM with the `BuildLimits` the app states: vCPUs, memory, and how long a build may run. It has no timer: the app calls `step` and `prune` as often as it chooses, from one task.

- `step` follows the build that is running, recording it as ready or failed when it ends, or starts the drive that has waited longest. A build the worker no longer knows of, as after it restarted, is pending again. A build the worker refuses to start, such as for too little free space, waits with the worker's reason (`DriveState::Waiting`) and is tried again at each step; the reason is recorded, and logged, only when it changes (`BuildStep::Waiting`, then `BuildStep::StillWaiting`), as Kubernetes keeps an unschedulable pod pending with its reason. Waiting isn't failing: nothing is wrong with the spec, and the build starts once the worker can take it. If the worker doesn't answer, the drive stays as it was and the error is returned.
- `prune(grace)` removes the worker's drives that nothing keeps. Kept are each profile's latest ready drive, the drives of environments that aren't deleted, pending, waiting and building ones, and any changed within `grace`, so a drive just saved again isn't removed under it. Go's Boxface has a grace of 15 minutes, built in; here the app states it.

## Templates

A `Template` fills in what a create leaves out, field by field: `image` (an `ImageRef`), `vcpus`, `memory_mib`, `disk_gib` and `profile`, each optional. `profile` is a profile's name, or `null` for none, which a template beneath it can't fill in. Templates are their owner's, by `TemplateName`, and no owner sees another's. A template's image and profile must be there when it is saved; an alias, and a profile's ready revision, are looked up again at each create.

`Catalog::resolve` turns a `Choice` (the name, the template it names if any, and what it states itself) into core's `CreateParams`:

1. each field from the choice;
2. then from the template it names, which must be saved;
3. then from the owner's `default` template, if they saved one.

Nothing else is filled in. A field still missing is `CatalogError::Missing`, naming every one, so a client learns all it must give at once; a profile left out everywhere is none. Go's Boxface has a built-in default (`main`, 2 vCPUs, 2048 MiB, 20 GiB) used until one is saved; here, an owner saves `default` themselves, or `boxface init` offers to.

A create is resolved when it is sent, and its idempotency key is compared with what it resolved to. A request sent again with its key after a template or alias it uses changed resolves to other parameters, and is refused, `409 idempotency_conflict`, rather than creating a second environment; the message says a template or alias may have changed. The first environment is found by its name, which is unique among the owner's. Comparing the request as sent, before it is resolved, would need core to take a hash from the app and a lookup by key before resolving; a retry races an edit only for as long as a retry takes, so that waits until a client retries over longer gaps.

## The store and the worker

The catalog keeps its records in a `CatalogStore`. Each method is one transaction; `boxface-store` implements it on the same database as the lifecycle, so removing an image checks the environments that use it in the same transaction, and `boxface_testing::CatalogChecks` checks a backend as `StoreChecks` checks the lifecycle.

It moves images and builds drives through a `CatalogWorker`, since the worker owns images, profile drives and build caches: `staged_images`, `import_image(source)`, `remove_image(id)`, `start_build`, `build_status`, `profile_drives`, `remove_profile_drive`, `remove_build_cache(owner)` and `storage`. `boxface_worker::WorkerClient` implements it over the worker's calls; `boxface_testing::FakeWorker` fakes it, with images a test stages and builds a test finishes.

```rust
let store = SqliteStore::open(&path).await?;
let worker = WorkerClient::new("/run/boxface/worker.sock", Duration::from_secs(5));
let lock = FlakeLock::parse(std::fs::read_to_string(&lock_path)?)?;
let catalog = Catalog::new(store.clone(), worker.clone(), lock);
let builder = catalog.builder(BuildLimits { vcpus, memory, timeout });
let boxface = Boxface::builder(store, worker, NoSharing).build();
```

## Storage

`Catalog::storage`, for an admin, says how the worker's state directory's filesystem is used: its size, what is free, and what images, profile drives, build caches and data disks take. `Catalog::remove_build_cache` removes the caller's own build cache, which their next build fills again; the worker refuses while a build runs.

## Not yet

- Imports and removals are logged with the admin who made them, not audited.
- An image removed while a create that resolved to it is being submitted is still made into that environment, whose start then fails.
- A dotfiles branch is read when the drive is built. Saving the same spec again reuses the drive, as in Go's Boxface, so a branch's new commits come with a new drive: another spec, a new lock, or a prune.
- The builder image is the worker's, and isn't among what names a drive: a change to how the builder builds needs a new lock or a prune to take effect, as Go's needs its builder version raised.
- A saved revision waits for the app's next `step`; nothing wakes the builder.
