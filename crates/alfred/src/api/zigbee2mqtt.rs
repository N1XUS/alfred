//! Zigbee panel of the `zigbee2mqtt` integration (admin only). Actions go
//! through the `zigbee2mqtt.*` services; live updates are the
//! `zigbee2mqtt_updated` / `zigbee2mqtt_event` bus events.

use super::{Admin, ApiResult, AppState};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::Value;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/zigbee2mqtt", get(status)).route("/api/zigbee2mqtt/networkmap", post(networkmap))
}

async fn status(State(_s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(crate::integrations::zigbee2mqtt::snapshot())
}

async fn networkmap(State(_s): State<AppState>, _a: Admin, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let routes = body.and_then(|b| b.0.get("routes").and_then(Value::as_bool)).unwrap_or(false);
    let b = crate::integrations::zigbee2mqtt::active().ok_or_else(|| anyhow::anyhow!("Zigbee2MQTT is not set up"))?;
    Ok(Json(b.networkmap(routes).await?))
}
