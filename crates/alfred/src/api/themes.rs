//! UI themes (docs/themes.md): the list (built-in + custom) and hub default for everyone signed
//! in; admins set the default and replace the custom themes (JSON / YAML, validated).

use super::{Admin, ApiError, ApiResult, AppState, CurrentUser};
use crate::themes::{self, Appearance, ThemesConfig};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/themes", get(list))
        .route("/api/themes/default", put(put_default))
        .route("/api/themes/custom", put(put_custom).layer(super::rest::large_body()))
}

fn body(cfg: &ThemesConfig) -> Value {
    let mut list: Vec<Value> = themes::builtins().into_iter().map(|(id, v)| json!({ "id": id, "builtin": true, "light": v.light, "dark": v.dark })).collect();
    list.extend(cfg.custom.iter().map(|(id, v)| json!({ "id": id, "builtin": false, "light": v.light, "dark": v.dark })));
    json!({ "themes": list, "default": cfg.default, "custom": cfg.custom })
}

/// Every theme plus the hub default. Any signed-in session (guests too: they get the default).
async fn list(State(s): State<AppState>, _u: CurrentUser) -> Json<Value> {
    Json(body(&themes::load(&s.hub.storage)))
}

/// Admin: the hub default theme / accent / mode (what guests and users without a choice see).
async fn put_default(State(s): State<AppState>, _a: Admin, Json(a): Json<Appearance>) -> ApiResult<Json<Value>> {
    let mut cfg = themes::load(&s.hub.storage);
    cfg.default = themes::validate_appearance(&cfg, &a).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
    themes::save(&s.hub.storage, &cfg)?;
    Ok(Json(body(&cfg)))
}

/// Admin: replace the custom themes. Body: JSON or YAML text (`name: {light: {…}, dark: {…}}`);
/// a 400 lists every problem, one per line. A removed theme stops being the hub default.
async fn put_custom(State(s): State<AppState>, _a: Admin, text: String) -> ApiResult<Json<Value>> {
    let custom = themes::parse_custom(&text).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.join("\n")))?;
    let mut cfg = themes::load(&s.hub.storage);
    cfg.custom = custom;
    if cfg.default.theme.as_deref().is_some_and(|t| !themes::exists(&cfg, t)) {
        cfg.default.theme = None;
    }
    themes::save(&s.hub.storage, &cfg)?;
    Ok(Json(body(&cfg)))
}
