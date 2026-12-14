//! `Catalog` over `SqliteStore` and `FakeWorker`: resolving a create, and importing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use boxface_catalog::{
    Added, Admin, Catalog, CatalogError, Choice, DefaultTemplate, Field, ImageAlias, ImageRef,
    ImportSource, NamedTemplate, Template, TemplateName,
};
use boxface_core::{DiskGib, ImageId, MemoryMib, OwnerId, Principal, Vcpus};
use boxface_store::SqliteStore;
use boxface_testing::{FakeWorker, flake_lock, image_id};

struct Host {
    catalog: Catalog,
    worker: FakeWorker,
    admin: Admin,
    alice: Principal,
}

async fn host() -> Host {
    let worker = FakeWorker::new();
    let alice = Principal {
        owner: OwnerId::try_from("alice").unwrap(),
    };
    Host {
        catalog: Catalog::new(
            SqliteStore::memory().await.unwrap(),
            worker.clone(),
            flake_lock(),
        ),
        worker,
        admin: Admin::new(alice.clone()),
        alice,
    }
}

fn main_alias() -> ImageAlias {
    ImageAlias::try_from("main").unwrap()
}

impl Host {
    async fn import(&self, source: &str, image: ImageId) -> Added {
        let source = ImportSource::try_from(source).unwrap();
        self.worker.stage(source.clone(), image);
        self.catalog.import(&self.admin, &source).await.unwrap()
    }

    async fn image(&self, n: u8) -> ImageId {
        match self.import(&format!("image-{n}"), image_id(n)).await {
            Added::New(image) => image.id,
            other => panic!("expected a new image, got {other:?}"),
        }
    }

    async fn save(&self, name: &str, template: Template) {
        let template = NamedTemplate {
            name: TemplateName::try_from(name).unwrap(),
            template,
        };
        self.catalog
            .save_template(&self.alice, &template)
            .await
            .unwrap();
    }
}

fn choice(template: Option<&str>, given: Template) -> Choice {
    Choice {
        name: "work".try_into().unwrap(),
        template: template.map(|name| TemplateName::try_from(name).unwrap()),
        given,
    }
}

fn sized(vcpus: u32, memory: u32, disk: u32) -> Template {
    Template {
        image: None,
        vcpus: Some(Vcpus::try_from(vcpus).unwrap()),
        memory_mib: Some(MemoryMib::try_from(memory).unwrap()),
        disk_gib: Some(DiskGib::try_from(disk).unwrap()),
        profile: None,
    }
}

#[tokio::test]
async fn each_field_comes_from_the_request_then_the_template_then_the_default() {
    let host = host().await;
    let image = host.image(1).await;
    host.catalog
        .point_alias(&host.admin, &main_alias(), &image)
        .await
        .unwrap();
    host.save(
        "default",
        Template {
            image: Some(ImageRef::Alias(main_alias())),
            ..sized(2, 2048, 20)
        },
    )
    .await;
    host.save(
        "big",
        Template {
            vcpus: Some(Vcpus::try_from(8).unwrap()),
            memory_mib: Some(MemoryMib::try_from(16384).unwrap()),
            ..Template::default()
        },
    )
    .await;
    let given = Template {
        vcpus: Some(Vcpus::try_from(4).unwrap()),
        ..Template::default()
    };
    let params = host
        .catalog
        .resolve(&host.alice, choice(Some("big"), given))
        .await
        .unwrap();
    assert_eq!(params.image, image);
    assert_eq!(params.resources.vcpus.get(), 4); // the request
    assert_eq!(params.resources.memory.get(), 16384); // big
    assert_eq!(params.resources.disk.get(), 20); // default
}

#[tokio::test]
async fn with_no_template_saved_every_missing_field_is_named() {
    let host = host().await;
    let given = Template {
        vcpus: Some(Vcpus::try_from(2).unwrap()),
        ..Template::default()
    };
    let error = host
        .catalog
        .resolve(&host.alice, choice(None, given))
        .await
        .unwrap_err();
    let CatalogError::Missing { fields, default } = &error else {
        panic!("expected missing fields, got {error:?}");
    };
    assert_eq!(fields, &[Field::Image, Field::MemoryMib, Field::DiskGib]);
    assert_eq!(*default, DefaultTemplate::Unsaved);
    assert_eq!(
        error.to_string(),
        "image, memory_mib, disk_gib must be given: in the request, in the template it names, \
         or in the default template, which isn't saved"
    );
}

#[tokio::test]
async fn a_template_that_isnt_saved_is_an_error_not_a_fallback() {
    let host = host().await;
    let error = host
        .catalog
        .resolve(&host.alice, choice(Some("big"), sized(2, 2048, 20)))
        .await
        .unwrap_err();
    assert!(matches!(error, CatalogError::NoSuchTemplate(name) if name.as_str() == "big"));
}

#[tokio::test]
async fn an_alias_is_looked_up_at_each_create() {
    let host = host().await;
    let (old, new) = (host.image(1).await, host.image(2).await);
    let through_main = || Template {
        image: Some(ImageRef::Alias(main_alias())),
        ..sized(2, 2048, 20)
    };
    let error = host
        .catalog
        .resolve(&host.alice, choice(None, through_main()))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        CatalogError::NoSuchImage(ImageRef::Alias(_))
    ));
    for image in [old, new] {
        host.catalog
            .point_alias(&host.admin, &main_alias(), &image)
            .await
            .unwrap();
        let params = host
            .catalog
            .resolve(&host.alice, choice(None, through_main()))
            .await
            .unwrap();
        assert_eq!(params.image, image);
    }
}

#[tokio::test]
async fn a_removed_image_cant_be_chosen_by_id() {
    let host = host().await;
    let image = host.image(1).await;
    host.catalog
        .remove_image(&host.admin, &image)
        .await
        .unwrap();
    let given = Template {
        image: Some(ImageRef::Id(image.clone())),
        ..sized(2, 2048, 20)
    };
    let error = host
        .catalog
        .resolve(&host.alice, choice(None, given))
        .await
        .unwrap_err();
    assert!(matches!(error, CatalogError::NoSuchImage(ImageRef::Id(ref id)) if *id == image));
    assert!(host.worker.images().is_empty());
}

#[tokio::test]
async fn importing_files_the_host_has_is_the_same_image() {
    let host = host().await;
    let first = host.image(1).await;
    let Added::Existing(existing) = host.import("again", image_id(1)).await else {
        panic!("expected the existing image");
    };
    assert_eq!(existing.id, first);
    assert_eq!(
        host.worker.images().into_iter().collect::<Vec<_>>(),
        vec![first]
    );
    // What was staged is left, as `docker load` leaves its file.
    assert_eq!(host.catalog.staged(&host.admin).await.unwrap().len(), 2);
}

#[tokio::test]
async fn an_image_an_alias_points_to_is_kept_and_named() {
    let host = host().await;
    let image = host.image(1).await;
    host.catalog
        .point_alias(&host.admin, &main_alias(), &image)
        .await
        .unwrap();
    let error = host
        .catalog
        .remove_image(&host.admin, &image)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the image is in use: aliases main point to it; move them first"
    );
    assert_eq!(host.worker.images().len(), 1);
}

#[tokio::test]
async fn a_template_must_name_an_image_the_host_has() {
    let host = host().await;
    let template = NamedTemplate {
        name: TemplateName::default_template(),
        template: Template {
            image: Some(ImageRef::Alias(main_alias())),
            ..Template::default()
        },
    };
    let error = host
        .catalog
        .save_template(&host.alice, &template)
        .await
        .unwrap_err();
    assert!(matches!(error, CatalogError::NoSuchImage(_)));
    assert!(
        host.catalog
            .templates(&host.alice)
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_template_is_read_with_its_fields_left_out_and_nothing_else() {
    let template: Template = serde_json::from_str(r#"{"vcpus": 2}"#).unwrap();
    assert_eq!(template.vcpus.map(Vcpus::get), Some(2));
    assert_eq!(template.image, None);
    assert!(serde_json::from_str::<Template>(r#"{"cpus": 2}"#).is_err());
}
