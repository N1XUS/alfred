use super::*;

// ------------------------------------------------------------------ webhooks & system

/// Rate limits for `/api/webhook/<id>` (one hub per process).
pub(super) static WEBHOOK_GUARD: std::sync::LazyLock<crate::automation::webhook::Guard> = std::sync::LazyLock::new(Default::default);

/// Unauthenticated webhook trigger (see `automation::webhook`): POST / PUT fire the
/// `webhook` event; GET / HEAD only when a trigger for this id allows them (else 405).
/// Always 200 otherwise, whether or not a trigger listens (ids are not enumerable); an id
/// no trigger uses fires nothing. Rate limits and the id are checked before the body
/// (at most 64 KiB, else 413) is read.
pub(super) async fn webhook(
    State(s): State<AppState>,
    method: axum::http::Method,
    ip: ClientIp,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Body,
) -> StatusCode {
    let known = crate::automation::webhook::known(&s.engine, &id);
    if !WEBHOOK_GUARD.allow(&id, &ip.0, known) {
        return StatusCode::TOO_MANY_REQUESTS;
    }
    let method = method.as_str().to_ascii_uppercase();
    if matches!(method.as_str(), "GET" | "HEAD") && !crate::automation::webhook::method_allowed(&s.engine, &id, &method) {
        return StatusCode::METHOD_NOT_ALLOWED;
    }
    if !known {
        return StatusCode::OK;
    }
    let Ok(body) = axum::body::to_bytes(body, crate::automation::webhook::MAX_BODY_BYTES).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let relay = crate::api::via_relay(&headers);
    let local = !relay && (crate::automation::webhook::is_local_ip(&ip.0) || s.auth.is_trusted_network(&ip.0, relay));
    let text = String::from_utf8_lossy(&body).to_string();
    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    s.hub.bus.fire(Event::new(
        EVENT_WEBHOOK,
        json!({ "webhook_id": id, "json": json_body, "data": text, "query": q, "method": method, "local": local }),
        Context::new(),
    ));
    StatusCode::OK
}

pub(super) fn rss_kb() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()
}

pub(super) async fn system(State(s): State<AppState>, u: CurrentUser) -> Json<Value> {
    let mut v = json!({
        "version": s.hub.version,
        "uptime_s": s.hub.started_at.elapsed().as_secs(),
        "memory_rss_kb": rss_kb(),
        "cpu_count": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "entities": s.hub.states.len(),
        "automations": s.engine.list().len(),
        "plugins": s.plugins.list().len(),
        "db_size_bytes": s.hub.storage.size_bytes(),
        "config_dir": s.hub.config_dir,
        "keepalive": crate::keepalive::status(),
        "disk_writes": s.hub.storage.writes(),
    });
    if !u.0.role.is_admin() {
        if let Some(o) = v.as_object_mut() {
            o.remove("config_dir");
        }
        // The crash note carries log lines.
        if let Some(sm) = v.pointer_mut("/keepalive/safe_mode").and_then(Value::as_object_mut) {
            sm.remove("crash");
        }
    }
    Json(v)
}

pub(super) async fn restart(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    tracing::warn!("restart requested via API");
    let hub = s.hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
        hub.trigger_shutdown();
    });
    Json(json!({}))
}

/// Update status plus the owner's upload settings.
pub(super) fn update_status_json(s: &AppState) -> Value {
    let mut v = crate::update::status(&s.hub.config_dir);
    v["allow_unsigned"] = json!(crate::update::allow_unsigned(&s.hub.storage));
    v["upload_key"] = json!(crate::update::settings().public_key.is_some());
    v
}

pub(super) async fn update_status(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    Json(update_status_json(&s))
}

/// Owner only (#51): raw body = a release archive `alfred-linux-<arch>.tar.gz` (or a bare `alfred`
/// binary) with its detached signature (`<file>.sig`) in `X-Alfred-Signature`, checked against the
/// release key; unsigned only when the owner allowed unsigned builds. Streamed to disk (never whole
/// in RAM, #52), then staged for the root update helper, which restarts the hub.
pub(super) async fn update_upload(
    State(s): State<AppState>,
    Owner(o): Owner,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Result<Json<Value>, crate::api::MsgApiError> {
    let max = crate::update::MAX_BYTES as u64;
    let too_large = crate::i18n::Msg::new("update.error.too_large").p("mb", max / 1024 / 1024);
    let up = crate::api::upload::to_file(body, &crate::update::upload_temp(&s.hub.config_dir), max, too_large).await?;
    let sig = headers.get(crate::update::SIG_HEADER).and_then(|v| v.to_str().ok());
    let allow_unsigned = crate::update::allow_unsigned(&s.hub.storage);
    let signed = crate::update::verify_upload(crate::update::settings().public_key.as_deref(), &up.sha256, sig, allow_unsigned)
        .map_err(|e| crate::api::MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    if !signed {
        tracing::warn!("update: {} uploaded an UNSIGNED build (sha256 {}): unsigned builds are allowed", o.username, up.sha256);
    }
    // The root helper checks the signature again; a bare binary's accepted signature goes along.
    let sig = signed.then(|| sig.unwrap_or_default().trim().to_owned());
    let dir = s.hub.config_dir.clone();
    let tmp = up.path.clone();
    tokio::task::spawn_blocking(move || crate::update::stage_upload(&dir, &tmp, sig.as_deref(), allow_unsigned))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| crate::api::MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(update_status_json(&s)))
}

/// Check the signed release feed now.
pub(super) async fn update_check(State(s): State<AppState>, _a: Admin) -> Json<Value> {
    crate::update::check().await;
    Json(update_status_json(&s))
}

/// Download, verify and stage the newest signed release (owner only, #51).
pub(super) async fn update_install(State(s): State<AppState>, _o: Owner) -> Result<Json<Value>, crate::api::MsgApiError> {
    let v = crate::update::install(&s.hub.config_dir).await.map_err(|e| crate::api::MsgApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    let mut st = update_status_json(&s);
    st["installing"] = json!(v);
    Ok(Json(st))
}

#[derive(Deserialize)]
pub(super) struct UpdateConfig {
    allow_unsigned: bool,
}

/// Owner's developer switch: accept uploaded builds without a release signature.
pub(super) async fn update_config(State(s): State<AppState>, Owner(o): Owner, Json(r): Json<UpdateConfig>) -> ApiResult<Json<Value>> {
    crate::update::set_allow_unsigned(&s.hub.storage, r.allow_unsigned)?;
    tracing::warn!("update: {} {} unsigned build uploads", o.username, if r.allow_unsigned { "allowed" } else { "disallowed" });
    Ok(Json(update_status_json(&s)))
}

#[derive(Deserialize)]
pub(super) struct LogsQ {
    limit: Option<usize>,
}

pub(super) async fn system_logs(_a: Admin, Query(q): Query<LogsQ>) -> Json<Value> {
    Json(json!(crate::logbuf::tail(q.limit.unwrap_or(200).min(2000))))
}

#[derive(Deserialize)]
pub(super) struct ImportReq {
    automations: Option<String>,
    scripts: Option<String>,
    scenes: Option<String>,
    /// Blueprint files: `automation/<path>.yaml` / `script/<path>.yaml` → YAML.
    #[serde(default)]
    blueprints: HashMap<String, String>,
    /// HA config directory on the hub's filesystem (reads automations.yaml,
    /// scripts.yaml, scenes.yaml and blueprints/**).
    config_dir: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

pub(super) async fn import_ha(State(s): State<AppState>, Admin(u): Admin, req: ReqCtx, Json(r): Json<ImportReq>) -> Result<Json<Value>, Response> {
    let bad = |e: ApiError| e.into_response();
    let job = import_job(r).map_err(bad)?;
    if job.dry_run {
        return Ok(Json(json!(job.run(&s, true).map_err(bad)?)));
    }
    // A later trigger runs imported steps with nobody there: everything is checked
    // before anything is saved.
    if crate::api::needs_step_up(&s, req.relay, req.token.as_deref()) {
        let plan = job.run(&s, true).map_err(bad)?;
        crate::api::security::saving_gate(&s, &u, &req, |_| plan.step_up)?;
    }
    Ok(Json(json!(job.run(&s, false).map_err(bad)?)))
}

/// A parsed import request.
struct ImportJob {
    config_dir: Option<std::path::PathBuf>,
    files: Vec<crate::automation::import::BlueprintFile>,
    automations: Option<String>,
    scripts: Option<String>,
    scenes: Option<String>,
    dry_run: bool,
}

impl ImportJob {
    fn run(&self, s: &AppState, dry_run: bool) -> ApiResult<crate::automation::import::Report> {
        use crate::automation::import::{import, import_config_dir};
        Ok(match &self.config_dir {
            Some(dir) => import_config_dir(&s.engine, &s.hub, dir, dry_run)?,
            None => import(&s.engine, &s.hub, &self.files, self.automations.as_deref(), self.scripts.as_deref(), self.scenes.as_deref(), dry_run)?,
        })
    }
}

fn import_job(r: ImportReq) -> ApiResult<ImportJob> {
    use crate::automation::import::BlueprintFile;
    let config_dir = r.config_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(Into::into);
    let mut files = vec![];
    for (k, yaml) in r.blueprints {
        let (domain, path) = k
            .trim_start_matches("blueprints/")
            .split_once('/')
            .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, format!("blueprint key '{k}' must be <domain>/<path>")))?;
        files.push(BlueprintFile { domain: domain.to_owned(), path: path.to_owned(), yaml });
    }
    files.sort_by(|a, b| (&a.domain, &a.path).cmp(&(&b.domain, &b.path)));
    Ok(ImportJob { config_dir, files, automations: r.automations, scripts: r.scripts, scenes: r.scenes, dry_run: r.dry_run })
}

pub(super) fn tempfile_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(format!(".backup-{}.redb", ulid::Ulid::new()))
}

/// Owner only: the archive holds every account's password hash and two-factor secret.
pub(super) async fn backup(State(s): State<AppState>, _o: crate::api::Owner) -> ApiResult<Response> {
    let dir = s.hub.config_dir.clone();
    // Make sure latest states are on disk.
    s.hub.snapshot_states();
    let storage = s.hub.storage.clone();
    let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        // The live database may be mid-write; archive a consistent snapshot instead.
        let snap = tempfile_path(&dir);
        storage.export_to(&snap)?;
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        let res = (|| -> anyhow::Result<()> {
            tar.append_path_with_name(&snap, "alfred.redb")?;
            Ok(())
        })();
        let _ = std::fs::remove_file(&snap);
        res?;
        for entry in std::fs::read_dir(&dir)? {
            let e = entry?;
            let name = e.file_name();
            let n = name.to_string_lossy();
            if n.starts_with('.') || n == "logs" || n.ends_with(".redb") || n.ends_with(".pre-reset") {
                continue;
            }
            if e.file_type()?.is_dir() {
                tar.append_dir_all(&*n, e.path())?;
            } else {
                tar.append_path_with_name(e.path(), &*n)?;
            }
        }
        Ok(tar.into_inner()?.finish()?)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let fname = format!("alfred-backup-{}.tar.gz", Utc::now().format("%Y%m%d-%H%M"));
    Ok(([(header::CONTENT_TYPE, "application/gzip".to_owned()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{fname}\""))], bytes)
        .into_response())
}
