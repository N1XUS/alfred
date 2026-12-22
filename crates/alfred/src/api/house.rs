//! House model + floor plan: `GET/PUT/DELETE /api/house`,
//! `POST /api/house/preview`, `POST /api/house/import`, `POST /api/house/undo` (images / PDFs go
//! through the configured vision AI). Edits: `house.*` services.

use super::{Admin, ApiError, ApiResult, AppState, CurrentUser};
use crate::core::Context;
use crate::house::{self, import, replace, vision, HousePlan};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/house", get(get_house).put(put_house).delete(delete_house))
        .route("/api/house/preview", post(preview))
        .route("/api/house/undo", post(undo_replace))
        .route("/api/house/drafts/{id}", get(get_draft))
        .route("/api/house/import", post(import_plan).layer(DefaultBodyLimit::max(25 * 1024 * 1024)))
}

async fn get_house(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let p = s.principal(&u.0);
    if p.all_scope() {
        return Json(house::snapshot(&s.hub));
    }
    Json(house::snapshot_for(&s.hub, |e| p.can_view(e)))
}

#[derive(Deserialize)]
struct PutBody {
    plan: HousePlan,
    #[serde(default = "yes")]
    create_areas: bool,
}
fn yes() -> bool {
    true
}

fn bad(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

/// Save a whole plan in place of the stored one: devices keep their spot by room name, and the old plan can be
/// put back with `POST /api/house/undo` until the next change. Adds `carried` ({kept, unplaced}) to the snapshot.
async fn put_house(State(s): State<AppState>, Admin(u): Admin, Json(b): Json<PutBody>) -> ApiResult<Json<Value>> {
    let (_, _, carry) = replace::replace(&s.hub, b.plan, b.create_areas, Context::user(u.id)).map_err(bad)?;
    let mut out = house::snapshot(&s.hub);
    out["carried"] = json!(carry);
    Ok(Json(out))
}

async fn undo_replace(State(s): State<AppState>, Admin(u): Admin) -> ApiResult<Json<Value>> {
    replace::undo(&s.hub, Context::user(u.id)).map_err(|e| ApiError(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(house::snapshot(&s.hub)))
}

async fn delete_house(State(s): State<AppState>, Admin(u): Admin) -> ApiResult<Json<Value>> {
    let removed = house::clear(&s.hub, Context::user(u.id))?;
    Ok(Json(json!({ "removed": removed })))
}

#[derive(Deserialize)]
struct PreviewBody {
    plan: HousePlan,
    /// Multiply all coordinates (e.g. metres per pixel from "measure one wall").
    #[serde(default)]
    scale: Option<f64>,
}

/// A plan the assistant drafted (chat preview card), with derived data. Admin: drafts are not yet the home's plan.
async fn get_draft(State(s): State<AppState>, _a: Admin, axum::extract::Path(id): axum::extract::Path<String>) -> ApiResult<Json<Value>> {
    house::draft_preview(&s.hub, &id)?
        .map(Json)
        .ok_or_else(|| crate::api::ApiError(axum::http::StatusCode::NOT_FOUND, "draft not found (only the last 10 drafts are kept)".into()))
}

async fn preview(State(s): State<AppState>, _a: Admin, Json(b): Json<PreviewBody>) -> ApiResult<Json<Value>> {
    let mut plan = b.plan;
    if let Some(k) = b.scale.filter(|k| *k > 0.0 && (*k - 1.0).abs() > 1e-9) {
        import::transform_plan(&mut plan, k, 0.0, 0.0);
    }
    let imp = import::Imported::plain(plan);
    Ok(Json(house::preview_or_apply(&s.hub, imp, false, Context::new())?))
}

#[derive(Deserialize)]
struct ImportBody {
    format: String,
    data: String,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    known_length_m: Option<f64>,
    #[serde(default)]
    px_per_m: Option<f64>,
    #[serde(default)]
    hint: Option<String>,
}

async fn import_plan(State(s): State<AppState>, _a: Admin, Json(b): Json<ImportBody>) -> ApiResult<Json<Value>> {
    let opts = import::Options { px_per_m: b.px_per_m, known_length_m: b.known_length_m };
    let imp = match b.format.as_str() {
        "image" | "pdf" => {
            let data = b.data.split_once(";base64,").map(|x| x.1).unwrap_or(&b.data).trim().to_owned();
            base64::engine::general_purpose::STANDARD.decode(&data).map_err(|_| ApiError(StatusCode::BAD_REQUEST, "data must be base64".into()))?;
            let media = b.media_type.clone().unwrap_or_else(|| if b.format == "pdf" { "application/pdf".into() } else { "image/jpeg".into() });
            let pcfg = s.ai.provider_cfg().map_err(|e| ApiError(StatusCode::CONFLICT, format!("{e:#}")))?;
            vision::extract(&vision::ProviderVision(pcfg), &media, &data, &opts, b.hint.as_deref(), vision::REFINE_ROUNDS)
                .await
                .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?
        }
        f => import::import_text(f, &b.data, &opts).map_err(bad)?,
    };
    Ok(Json(house::preview_or_apply(&s.hub, imp, false, Context::new())?))
}
