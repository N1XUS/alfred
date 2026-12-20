use super::*;

// ------------------------------------------------------------------ AI

pub(super) async fn ai_config(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let mut v = s.ai.config_json();
    if !u.0.role.is_admin() {
        if let Some(o) = v.as_object_mut() {
            for k in ["base_url", "system_prompt_extra", "monthly_limit"] {
                o.remove(k);
            }
        }
    }
    Json(v)
}

#[derive(Deserialize)]
pub(super) struct AiConfigReq {
    #[serde(flatten)]
    cfg: AiConfig,
    api_key: Option<String>,
}

pub(super) async fn put_ai_config(State(s): State<AppState>, _a: Admin, Json(r): Json<AiConfigReq>) -> ApiResult<Json<Value>> {
    s.ai.set_config(r.cfg, r.api_key)?;
    Ok(Json(s.ai.config_json()))
}

/// What the saved settings send to the provider, as the code that sends it builds it.
pub(super) async fn ai_preview(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx) -> ApiResult<Json<Value>> {
    Ok(Json(s.ai.preview(&caller(&s, &CurrentUser(u), &req))?))
}

/// Tokens and estimated cost this month.
pub(super) async fn ai_usage(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(s.ai.usage())
}

#[derive(Deserialize, Default)]
pub(super) struct ModelsReq {
    provider: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    allow_local: Option<bool>,
}

/// Models the provider offers (admin: may use the stored API key).
pub(super) async fn ai_models(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx, body: Option<Json<ModelsReq>>) -> ApiResult<Json<Value>> {
    let r = body.map(|Json(r)| r).unwrap_or_default();
    let models = s.ai.list_models(r.provider, r.base_url, r.api_key, r.allow_local, &caller(&s, &CurrentUser(u), &req)).await?;
    Ok(Json(json!({ "models": models })))
}

#[derive(Deserialize)]
pub(super) struct ConvReq {
    #[serde(default)]
    text: String,
    conversation_id: Option<String>,
    #[serde(default)]
    attachments: Vec<crate::ai::provider::Attachment>,
}

/// The assistant acts as the user; from away (relay) its sensitive actions wait for an
/// approval with step-up.
pub(super) fn caller(s: &AppState, u: &CurrentUser, req: &ReqCtx) -> Caller {
    Caller::user(s.principal(&u.0).with_remote(req.relay)).with_language(Some(s.hub.core_config().resolve_language(u.0.language.as_deref(), None).to_owned()))
}

pub(super) async fn ai_converse(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<ConvReq>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.ai.converse_with(&r.text, &r.attachments, r.conversation_id, caller(&s, &u, &req), None).await?)))
}

pub(super) async fn ai_stream(State(s): State<AppState>, u: CurrentUser, req: ReqCtx, Json(r): Json<ConvReq>) -> impl IntoResponse {
    let who = caller(&s, &u, &req);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AiEvent>();
    let ai = s.ai.clone();
    let tx2 = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = ai.converse_with(&r.text, &r.attachments, r.conversation_id, who, Some(tx)).await {
            let _ = tx2.send(AiEvent::Error { message: format!("{e:#}") });
        }
    });
    let stream = async_stream::stream! {
        while let Some(ev) = rx.recv().await {
            let v = serde_json::to_value(&ev).unwrap_or_default();
            let name = v.get("event").and_then(Value::as_str).unwrap_or("message").to_owned();
            let mut data = v.clone();
            if let Some(o) = data.as_object_mut() { o.remove("event"); }
            let done = matches!(ev, AiEvent::Done { .. } | AiEvent::Error { .. });
            yield Ok::<_, std::convert::Infallible>(SseEvent::default().event(name).data(data.to_string()));
            if done { break; }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

pub(super) async fn tls_ca_cert() -> ApiResult<Response> {
    let t = crate::tls::current().ok_or_else(|| not_found("HTTPS is off (http.https_port = 0)"))?;
    // DER as application/x-x509-ca-cert: iOS/macOS/Android open their "install certificate" flow for it.
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-x509-ca-cert".to_owned()),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"alfred-local-ca.crt\"".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        t.ca_der().to_vec(),
    )
        .into_response())
}

pub(super) async fn tls_status(_u: CurrentUser) -> Json<Value> {
    Json(crate::tls::current().map(|t| t.status()).unwrap_or_else(|| json!({ "enabled": false })))
}

pub(super) async fn ai_conversations(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    Json(json!(s.ai.conversations(Some(&u.0.id))))
}

pub(super) async fn ai_conversation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let c = s.ai.conversation(&id).filter(|c| c.user_id.as_deref() == Some(u.0.id.as_str()) || u.0.role.is_admin()).ok_or_else(|| not_found("conversation"))?;
    Ok(Json(json!({ "id": c.id, "title": c.title, "messages": c.messages })))
}

pub(super) async fn ai_delete_conversation(State(s): State<AppState>, u: CurrentUser, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    // Only the owner (or an admin) may delete; others get the same 404 as a missing id.
    s.ai.conversation(&id).filter(|c| c.user_id.as_deref() == Some(u.0.id.as_str()) || u.0.role.is_admin()).ok_or_else(|| not_found("conversation"))?;
    s.ai.delete_conversation(&id)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub(super) struct PromptReq {
    prompt: String,
}

pub(super) async fn ai_automation(State(s): State<AppState>, _a: Admin, Json(r): Json<PromptReq>) -> ApiResult<Json<Value>> {
    Ok(Json(s.ai.draft_automation(&r.prompt).await?))
}

pub(super) async fn ai_insights(State(s): State<AppState>, _a: Admin) -> ApiResult<Json<Value>> {
    Ok(Json(s.ai.insights().await?))
}
