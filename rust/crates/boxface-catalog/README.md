# boxface-catalog

What Boxface environments are made from:

- `Catalog`: the host's images and aliases, changed by an `Admin`, and each owner's templates. `resolve` turns a create's `Choice` into core's parameters: each field from the request, then the template it names, then the owner's `default`, with nothing built in.
- `CatalogStore`: where it keeps them, which `boxface-store` implements on the lifecycle's database.
- `ImageWorker`: how it moves images in and out of the worker's images directory, which `boxface-worker`'s client implements.
- `ImageAlias`, `ImageRef`, `ImportSource`, `TemplateName`: the values it checks where they enter. An image's id, `boxface_core::ImageId`, is its digest.

- [The catalog](../../docs/catalog.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).
