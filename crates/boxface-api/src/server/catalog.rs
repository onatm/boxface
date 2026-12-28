//! The catalog: images and aliases, the caller's profiles and templates, and storage.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use boxface_catalog::{
    Added, Admin, Catalog, ImageAlias, NamedTemplate, ProfileName, ProfileSpec, Saved, Template,
    TemplateName,
};
use boxface_core::ImageId;

use super::{Failure, Named, catalog_failure};
use crate::Caller;
use crate::wire::{
    ApiError, ErrorCode, ImageView, ImportImage, PointAlias, ProfileHistory, ProfileView,
    RevisionView, StagedImageView, StorageView, TemplateView,
};

pub(super) fn router(catalog: Catalog) -> Router {
    Router::new()
        .route("/v1/images", get(images).post(import))
        .route("/v1/images/staged", get(staged))
        .route("/v1/images/{id}", axum::routing::delete(remove_image))
        .route(
            "/v1/image-aliases/{name}",
            put(point_alias).delete(remove_alias),
        )
        .route("/v1/templates", get(templates))
        .route(
            "/v1/templates/{name}",
            get(template).put(save_template).delete(remove_template),
        )
        .route("/v1/profiles", get(profiles))
        .route(
            "/v1/profiles/{name}",
            get(profile).put(save_profile).delete(remove_profile),
        )
        .route("/v1/storage", get(storage))
        .route(
            "/v1/storage/build-cache",
            axum::routing::delete(remove_build_cache),
        )
        .with_state(catalog)
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure(ApiError::new(ErrorCode::InvalidRequest, message))
}

fn in_path<T: TryFrom<String, Error = boxface_core::InvalidValue>>(
    raw: String,
) -> Result<T, Failure> {
    T::try_from(raw).map_err(|e| invalid(e.to_string()))
}

/// The caller as an admin, or `403`.
pub(super) fn admin(caller: &Caller) -> Result<Admin, Failure> {
    caller.admin().ok_or_else(|| {
        Failure(ApiError::new(
            ErrorCode::Forbidden,
            "only the host's admin may do this: change its images and aliases, or see its storage and memory",
        ))
    })
}

fn failed(error: boxface_catalog::CatalogError) -> Failure {
    catalog_failure(error, Named::InPath)
}

async fn images(State(catalog): State<Catalog>) -> Result<Json<Vec<ImageView>>, Failure> {
    let images = catalog.images().await.map_err(failed)?;
    Ok(Json(images.into_iter().map(ImageView::from).collect()))
}

async fn staged(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<StagedImageView>>, Failure> {
    let staged = catalog.staged(&admin(&caller)?).await.map_err(failed)?;
    Ok(Json(
        staged.into_iter().map(StagedImageView::from).collect(),
    ))
}

/// `201` with a new image; `200` with the one the host had with the same digest.
async fn import(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    body: Result<Json<ImportImage>, JsonRejection>,
) -> Result<Response, Failure> {
    let admin = admin(&caller)?;
    let Json(body) = body.map_err(|e| invalid(e.body_text()))?;
    Ok(
        match catalog.import(&admin, &body.source).await.map_err(failed)? {
            Added::New(image) => {
                (StatusCode::CREATED, Json(ImageView::from(image))).into_response()
            }
            Added::Existing(image) => {
                (StatusCode::OK, Json(ImageView::from(image))).into_response()
            }
        },
    )
}

async fn remove_image(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let admin = admin(&caller)?;
    let id: ImageId = raw
        .parse()
        .map_err(|_| invalid(format!("{raw:?} isn't an image id")))?;
    catalog.remove_image(&admin, &id).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn point_alias(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    body: Result<Json<PointAlias>, JsonRejection>,
) -> Result<StatusCode, Failure> {
    let admin = admin(&caller)?;
    let alias: ImageAlias = in_path(raw)?;
    let Json(body) = body.map_err(|e| invalid(e.body_text()))?;
    catalog
        .point_alias(&admin, &alias, &body.image)
        .await
        // The image is named in the body.
        .map_err(|e| catalog_failure(e, Named::InBody))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_alias(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let admin = admin(&caller)?;
    let alias: ImageAlias = in_path(raw)?;
    catalog.remove_alias(&admin, &alias).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn templates(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<TemplateView>>, Failure> {
    let templates = catalog.templates(&caller.principal).await.map_err(failed)?;
    Ok(Json(
        templates.into_iter().map(TemplateView::from).collect(),
    ))
}

async fn template(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<TemplateView>, Failure> {
    let name: TemplateName = in_path(raw)?;
    let template = catalog
        .template(&caller.principal, &name)
        .await
        .map_err(failed)?;
    Ok(Json(TemplateView::from(NamedTemplate { name, template })))
}

async fn save_template(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    body: Result<Json<Template>, JsonRejection>,
) -> Result<Json<TemplateView>, Failure> {
    let name: TemplateName = in_path(raw)?;
    let Json(template) = body.map_err(|e| invalid(e.body_text()))?;
    let named = NamedTemplate { name, template };
    catalog
        .save_template(&caller.principal, &named)
        .await
        // The image is named in the body.
        .map_err(|e| catalog_failure(e, Named::InBody))?;
    Ok(Json(TemplateView::from(named)))
}

async fn remove_template(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let name: TemplateName = in_path(raw)?;
    catalog
        .remove_template(&caller.principal, &name)
        .await
        .map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn profiles(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<ProfileView>>, Failure> {
    let profiles = catalog.profiles(&caller.principal).await.map_err(failed)?;
    Ok(Json(profiles.into_iter().map(ProfileView::from).collect()))
}

async fn profile(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<ProfileHistory>, Failure> {
    let name: ProfileName = in_path(raw)?;
    let (profile, revisions) = catalog
        .profile(&caller.principal, &name)
        .await
        .map_err(failed)?;
    Ok(Json(ProfileHistory {
        name: profile.name,
        created_at: profile.created_at,
        revisions: revisions.into_iter().map(RevisionView::from).collect(),
    }))
}

/// `201` with a new revision, of a new profile or not; `200` if the latest builds the same
/// drive already.
async fn save_profile(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    body: Result<Json<ProfileSpec>, JsonRejection>,
) -> Result<Response, Failure> {
    let name: ProfileName = in_path(raw)?;
    let Json(spec) = body.map_err(|e| invalid(e.body_text()))?;
    let saved = catalog
        .save_profile(&caller.principal, &name, &spec)
        .await
        .map_err(failed)?;
    Ok(match saved {
        Saved::New(profile) => {
            (StatusCode::CREATED, Json(ProfileView::from(profile))).into_response()
        }
        Saved::Unchanged(profile) => {
            (StatusCode::OK, Json(ProfileView::from(profile))).into_response()
        }
    })
}

async fn remove_profile(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let name: ProfileName = in_path(raw)?;
    catalog
        .remove_profile(&caller.principal, &name)
        .await
        .map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn storage(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<StorageView>, Failure> {
    let storage = catalog.storage(&admin(&caller)?).await.map_err(failed)?;
    Ok(Json(storage.into()))
}

/// The caller's own build cache.
async fn remove_build_cache(
    State(catalog): State<Catalog>,
    Extension(caller): Extension<Caller>,
) -> Result<StatusCode, Failure> {
    catalog
        .remove_build_cache(&caller.principal)
        .await
        .map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}
