# boxface-catalog

What Boxface environments are made from:

- `Catalog`: the host's images and aliases, changed by an `Admin`, and each owner's profiles and templates. `resolve` turns a create's `Choice` into core's parameters: each field from the request, then the template it names, then the owner's `default`, with nothing built in.
- `ProfileSpec`, `FlakeLock`, `BuildInputs`: what a profile asks for, the pins its flake uses, and what its drive is built from, whose hash is the drive's id.
- `Builder`: builds drives one at a time and prunes the ones nothing keeps, when the app calls it.
- `CatalogStore`: where it keeps them, which `boxface-store` implements on the lifecycle's database.
- `CatalogWorker`: how it moves images and builds drives through the worker, which `boxface-worker`'s client implements.
- `ImageAlias`, `ImageRef`, `ImportSource`, `ProfileName`, `TemplateName`: the names it checks where they enter. An image's id, `boxface_core::ImageId`, is its digest; a drive's, `boxface_core::ProfileDriveId`, the hash of what it is built from.

- [The catalog](../../docs/catalog.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).
