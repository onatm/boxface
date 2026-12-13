# The catalog

An environment is made from an image, given resources, and created by name. `boxface-catalog` holds what those choices are made from: the host's images, the aliases that name them, and each owner's templates. Core takes ids as given; the catalog is what an app asks first, to turn a request into them.

## Images

An `Image` is a kernel and a root filesystem in the worker's images directory, in a directory named by its `ImageId`. It has an `ImageDigest`: `sha256:` and the hash of each file's name, a newline, and its contents, in order (`vmlinux`, then `rootfs.ext4`), as Go's Boxface hashes them.

Images are the host's, so changing them takes an `Admin`: a principal the app trusts with the host, as `boxface-api` makes one for a caller whose authority is `Admin`. Anyone may list them.

- **Import.** An admin stages a directory with `vmlinux` and `rootfs.ext4` in the worker's imports directory, named by an `ImportSource` (a lowercase letter or digit, then up to 63 lowercase letters, digits, dots, underscores and hyphens), and imports it. The worker copies it in, hashing as it goes, and removes the staged directory. If the host has an image with that digest already, that image is returned, as `Added::Existing`, and the copy is removed.
- **Remove.** An image is kept while an alias points to it or an environment that isn't deleted uses it; the error names them. Removing one removed before succeeds again and removes its files, so a retry after the worker failed finishes the job. A removed image's record stays, since deleted environments name it; importing the same files later gives a new id.

The worker runs as root and an admin stages images as another user, so the worker never trusts the staged files' paths or owners: each file is opened without following a link, must be a regular file with one link, and is copied into a directory root makes. Whoever staged the files can't change the image afterwards, and a link can't point the worker at another file.

## Aliases

An `ImageAlias`, such as `main`, names an image: a lowercase letter, then up to 62 lowercase letters, digits and hyphens, and never a UUID. An admin points one at an image, which makes it or moves it; environments made through it before keep the image they were made with. An `ImageRef` names an image either way: as text, a UUID is an id and anything else an alias.

## Templates

A `Template` fills in what a create leaves out, field by field: `image` (an `ImageRef`), `vcpus`, `memory_mib` and `disk_gib`, each optional. Templates are their owner's, by `TemplateName`, and no owner sees another's. A template's image must be there when it is saved; an alias in it is looked up again at each create.

`Catalog::resolve` turns a `Choice` (the name, the template it names if any, what it states itself, and the profile) into core's `CreateParams`:

1. each field from the choice;
2. then from the template it names, which must be saved;
3. then from the owner's `default` template, if they saved one.

Nothing else is filled in. A field still missing is `CatalogError::Missing`, naming every one, so a client learns all it must give at once. Go's Boxface has a built-in default (`main`, 2 vCPUs, 2048 MiB, 20 GiB) used until one is saved; here, an owner saves `default` themselves, or `boxface init` offers to.

A create is resolved when it is sent. With an idempotency key, a request sent again after its template or alias changed resolves to other parameters, and is refused as a key reused with another request rather than creating a second environment.

## The store and the worker

The catalog keeps its records in a `CatalogStore`. Each method is one transaction; `boxface-store` implements it on the same database as the lifecycle, so removing an image checks the environments that use it in the same transaction, and `boxface_testing::CatalogChecks` checks a backend as `StoreChecks` checks the lifecycle.

It moves images through an `ImageWorker`, since the worker owns the images directory: `staged_images`, `import_image(source, id)` and `remove_image(id)`. `boxface_worker::WorkerClient` implements it, over the worker's `StagedImages`, `ImportImage` and `RemoveImage` calls; `boxface_testing::FakeWorker` fakes it, with images a test stages.

```rust
let store = SqliteStore::open(&path).await?;
let worker = WorkerClient::new("/run/boxface/worker.sock", Duration::from_secs(5));
let catalog = Catalog::new(store.clone(), worker.clone());
let boxface = Boxface::builder(store, worker, NoSharing).build();
```

## Not yet

- Profiles, and a template's profile, come with profile builds.
- Imports and removals are logged with the admin who made them, not audited. A crash after the worker copied an image in and before the store recorded it leaves its directory, which the log names.
- An image removed while a create that resolved to it is being submitted is still made into that environment, whose start then fails.
