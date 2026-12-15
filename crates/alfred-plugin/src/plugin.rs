//! The plugin runtime: state, handler registration, info and the hub API.

use crate::*;

/// Log level for [`Plugin::log`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// debug
    Debug,
    /// info
    Info,
    /// warn
    Warn,
    /// error
    Error,
}

impl Level {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

pub(crate) enum Out {
    Line(String),
    Flush(oneshot::Sender<()>),
}

pub(crate) struct Pending {
    pub(crate) tx: oneshot::Sender<Result<Value, RpcError>>,
    pub(crate) on_result: Option<ResultHook>,
}

pub(crate) struct ServiceEntry {
    pub(crate) handler: ServiceFn,
    pub(crate) desc: ServiceDesc,
    pub(crate) announce: bool,
}

/// Locks recover from poisoning: a panicking user callback must not take the SDK down with it.
pub(crate) struct Inner {
    pub(crate) out_tx: mpsc::UnboundedSender<Out>,
    pub(crate) out_rx: Mutex<Option<mpsc::UnboundedReceiver<Out>>>,
    pub(crate) next_id: AtomicU64,
    pub(crate) pending: Mutex<HashMap<u64, Pending>>,
    pub(crate) services: RwLock<HashMap<(String, String), ServiceEntry>>,
    pub(crate) subs: RwLock<HashMap<u64, EventFn>>,
    pub(crate) config: RwLock<Value>,
    pub(crate) plugin_id: RwLock<Option<String>>,
    pub(crate) config_dir: RwLock<Option<String>>,
    pub(crate) hub_version: RwLock<Option<String>>,
    pub(crate) config_hooks: RwLock<Vec<ConfigFn>>,
    pub(crate) shutdown_hooks: RwLock<Vec<HookFn>>,
    pub(crate) hub_api: RwLock<u32>,
    pub(crate) setup_entry: RwLock<Option<EntryFn>>,
    pub(crate) unload_entry: RwLock<Option<EntryFn>>,
    pub(crate) flow: RwLock<Option<FlowFn>>,
    pub(crate) diagnostics: RwLock<Option<DiagFn>>,
    pub(crate) entries: RwLock<HashMap<String, Entry>>,
    pub(crate) flows: Mutex<HashMap<String, FlowState>>,
    pub(crate) stop_tx: watch::Sender<Option<Result<(), String>>>,
    pub(crate) stopping: AtomicBool,
    pub(crate) request_timeout: RwLock<Duration>,
}

/// The plugin runtime. Cheap to clone (all clones share state).
#[derive(Clone)]
pub struct Plugin {
    pub(crate) inner: Arc<Inner>,
}

impl Default for Plugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin {
    /// Create the runtime. Messages sent before [`Plugin::run`] are queued.
    pub fn new() -> Self {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (stop_tx, _) = watch::channel(None);
        Self {
            inner: Arc::new(Inner {
                out_tx,
                out_rx: Mutex::new(Some(out_rx)),
                next_id: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                services: RwLock::new(HashMap::new()),
                subs: RwLock::new(HashMap::new()),
                config: RwLock::new(json!({})),
                plugin_id: RwLock::new(None),
                config_dir: RwLock::new(None),
                hub_version: RwLock::new(None),
                config_hooks: RwLock::new(Vec::new()),
                shutdown_hooks: RwLock::new(Vec::new()),
                hub_api: RwLock::new(1),
                setup_entry: RwLock::new(None),
                unload_entry: RwLock::new(None),
                flow: RwLock::new(None),
                diagnostics: RwLock::new(None),
                entries: RwLock::new(HashMap::new()),
                flows: Mutex::new(HashMap::new()),
                stop_tx,
                stopping: AtomicBool::new(false),
                request_timeout: RwLock::new(Duration::from_secs(30)),
            }),
        }
    }

    /// Change the timeout for requests to the hub (default 30 s).
    pub fn set_request_timeout(&self, t: Duration) {
        *self.inner.request_timeout.write().unwrap_or_else(PoisonError::into_inner) = t;
    }

    // ------------------------------------------------------------------ info

    /// User options (from `initialize` / `config_updated`).
    pub fn config(&self) -> Value {
        self.inner.config.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// User options deserialized into `T`.
    pub fn config_as<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        Ok(serde_json::from_value(self.config())?)
    }

    /// Plugin id as known by the hub.
    pub fn plugin_id(&self) -> Option<String> {
        self.inner.plugin_id.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Writable per-plugin data directory.
    pub fn config_dir(&self) -> Option<String> {
        self.inner.config_dir.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Hub version.
    pub fn hub_version(&self) -> Option<String> {
        self.inner.hub_version.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    // ------------------------------------------------------------------ handlers

    /// Handle `domain.service` (`service = "*"` matches any service of the domain).
    /// The handler's `Ok` value is serialized as the call's `response`; return
    /// an [`RpcError`] inside the `anyhow::Error` to choose the error code.
    ///
    /// Services outside [`ENTITY_DOMAINS`] are announced to the hub in the
    /// `initialize` result; use [`Plugin::on_service_with`] to control that.
    pub fn on_service<F, Fut, R>(&self, domain: &str, service: &str, handler: F) -> &Self
    where
        F: Fn(ServiceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<R>> + Send + 'static,
        R: Serialize + 'static,
    {
        let announce = !ENTITY_DOMAINS.contains(&domain) && service != "*";
        self.on_service_with(ServiceDesc::new(domain, service), announce, handler)
    }

    /// Like [`Plugin::on_service`] with an explicit description and announce flag.
    pub fn on_service_with<F, Fut, R>(&self, desc: ServiceDesc, announce: bool, handler: F) -> &Self
    where
        F: Fn(ServiceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<R>> + Send + 'static,
        R: Serialize + 'static,
    {
        let handler: ServiceFn = Arc::new(move |call| {
            let fut = handler(call);
            Box::pin(async move { Ok(serde_json::to_value(fut.await?)?) })
        });
        self.inner.services.write().unwrap_or_else(PoisonError::into_inner).insert(
            (desc.domain.clone(), desc.service.clone()),
            ServiceEntry {
                handler,
                desc,
                announce,
            },
        );
        self
    }

    /// Called with the new options when the user edits the plugin config.
    pub fn on_config_updated<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.inner
            .config_hooks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(move |v| Box::pin(f(v))));
        self
    }

    /// Called on `shutdown` / stdin EOF / SIGTERM before the process exits.
    pub fn on_shutdown<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.inner
            .shutdown_hooks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::new(move || Box::pin(f())));
        self
    }

    /// v2: set up one config entry (register its entities with
    /// [`EntityConfig::entry`]). An error reports the entry as failed; the hub
    /// retries with back-off unless it looks like bad credentials.
    pub fn on_setup_entry<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Entry) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        *self.inner.setup_entry.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    /// v2: an entry is unloaded (disabled, edited, deleted): stop its tasks.
    /// The hub marks its entities unavailable (or removes them) itself.
    pub fn on_unload_entry<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Entry) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        *self.inner.unload_entry.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    /// v2 (`config_flow = true`): answer every setup-flow step.
    pub fn on_flow<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Flow) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<FlowResult>> + Send + 'static,
    {
        *self.inner.flow.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |fl| Box::pin(f(fl))));
        self
    }

    /// v2: support data for "Download diagnostics" (the hub redacts secrets again).
    pub fn on_diagnostics<F, Fut>(&self, f: F) -> &Self
    where
        F: Fn(Option<Entry>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<Value>> + Send + 'static,
    {
        *self.inner.diagnostics.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    /// Plugin API major announced by the hub in `initialize` (1 for old hubs).
    pub fn hub_api(&self) -> u32 {
        *self.inner.hub_api.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Config entries currently set up (v2).
    pub fn entries(&self) -> Vec<Entry> {
        self.inner.entries.read().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    // ------------------------------------------------------------------ hub API

    /// Publish many states in one call (v2 hub; one call each on a v1 hub).
    /// Returns `{ "count", "errors": [{entity_id, error}] }`.
    pub async fn set_states(&self, states: Vec<StateUpdate>) -> anyhow::Result<Value> {
        if self.hub_api() < 2 {
            let n = states.len();
            for s in states {
                self.set_state(&s.entity_id, &s.state, Value::Object(s.attributes)).await?;
            }
            return Ok(json!({ "count": n, "errors": [] }));
        }
        self.request("set_states", json!({ "states": states })).await
    }

    /// Fresh OAuth2 access token of one of this plugin's entries (manifest
    /// `[oauth2]`). The hub refreshes and stores tokens; the refresh token and
    /// client secret never reach the plugin. `force_refresh` after a 401.
    pub async fn oauth2_token(&self, entry_id: &str, force_refresh: bool) -> anyhow::Result<String> {
        let mut p = json!({ "entry_id": entry_id });
        if force_refresh {
            p["force_refresh"] = json!(true);
        }
        token_of(self.request("oauth2_token", p).await?)
    }

    /// Access token of a setup flow after the hub's sign-in step (to look up
    /// the account before creating the entry).
    pub async fn flow_oauth2_token(&self, flow: &Flow) -> anyhow::Result<String> {
        token_of(self.request("oauth2_token", json!({ "flow_id": flow.flow_id })).await?)
    }

    /// A running entry's credentials stopped working: the hub marks it
    /// `reauth_required` and asks the user to Reconnect.
    pub async fn request_reauth(&self, entry_id: &str, message: &str) -> anyhow::Result<()> {
        self.request("request_reauth", json!({ "entry_id": entry_id, "message": message })).await?;
        Ok(())
    }

    /// Register (or re-register) an entity.
    pub async fn register_entity(&self, mut cfg: EntityConfig) -> anyhow::Result<Entity> {
        if self.hub_api() < 2 {
            // v1 hub: metadata as plain attributes.
            for (k, v) in std::mem::take(&mut cfg.meta) {
                cfg.attributes.insert(k, v);
            }
            cfg.entry_id = None;
        }
        let r = self
            .request("register_entity", serde_json::to_value(&cfg)?)
            .await?;
        let entity_id = r
            .get("entity_id")
            .and_then(Value::as_str)
            .or_else(|| r.as_str())
            .ok_or_else(|| anyhow::anyhow!("register_entity: no entity_id in {r}"))?
            .to_string();
        Ok(Entity {
            plugin: self.clone(),
            entity_id,
        })
    }

    /// Publish a state. `attributes` (object or null) are merged into existing ones.
    /// Only entities this plugin registered; others are refused.
    pub async fn set_state(
        &self,
        entity_id: &str,
        state: impl ToString,
        attributes: Value,
    ) -> anyhow::Result<Value> {
        let mut p = json!({ "entity_id": entity_id, "state": state.to_string(), "merge": true });
        if attributes.as_object().is_some_and(|o| !o.is_empty()) {
            p["attributes"] = attributes;
        }
        self.request("set_state", p).await
    }

    /// Call a hub service without a target: `call_service("notify.notify", json!({"message": "hi"}))`.
    /// Returns `{ "changed_states", "response" }`. The service must be listed in
    /// `call_services` of `plugin.toml` (its own services need no entry).
    pub async fn call_service(&self, service: &str, data: Value) -> anyhow::Result<Value> {
        self.call_service_target(service, Value::Null, data).await
    }

    /// Call a hub service with a target, e.g. `json!({"entity_id": "switch.heater"})`.
    /// A plain string target is treated as an entity_id.
    pub async fn call_service_target(
        &self,
        service: &str,
        target: Value,
        data: Value,
    ) -> anyhow::Result<Value> {
        let (domain, svc) = service
            .split_once('.')
            .ok_or_else(|| anyhow::anyhow!("service must be 'domain.service', got {service:?}"))?;
        let mut p = json!({ "domain": domain, "service": svc, "data": if data.is_null() { json!({}) } else { data } });
        match target {
            Value::Null => {}
            Value::String(id) => p["target"] = json!({ "entity_id": id }),
            t => p["target"] = t,
        }
        self.request("call_service", p).await
    }

    /// Current state of an own entity or of a domain in `read_states` (`None` if unknown).
    pub async fn get_state(&self, entity_id: &str) -> anyhow::Result<Option<Value>> {
        let v = self
            .request("get_state", json!({ "entity_id": entity_id }))
            .await?;
        Ok((!v.is_null()).then_some(v))
    }

    /// States it may read (own entities + `read_states` domains), optionally filtered by domain.
    pub async fn get_states(&self, domain: Option<&str>) -> anyhow::Result<Vec<Value>> {
        let p = domain.map_or_else(|| json!({}), |d| json!({ "domain": d }));
        Ok(serde_json::from_value(
            self.request("get_states", p).await?,
        )?)
    }

    /// Fire an event on the hub bus. The type must be listed in `fire_events` (hub types like
    /// `state_changed` are never allowed).
    pub async fn fire_event(&self, event_type: &str, data: Value) -> anyhow::Result<()> {
        self.request(
            "fire_event",
            json!({ "event_type": event_type, "data": data }),
        )
        .await?;
        Ok(())
    }

    /// Subscribe to events (`None` = all types). The handler receives the full Event object.
    /// The type must be listed in `subscribe_events` (`"*"` for `None`); `state_changed`
    /// arrives only for entities it may read.
    /// Returns the subscription id.
    pub async fn subscribe<F, Fut>(
        &self,
        event_type: Option<&str>,
        handler: F,
    ) -> anyhow::Result<u64>
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let h: EventFn = Arc::new(move |v| Box::pin(handler(v)));
        let inner = self.inner.clone();
        // Bind the handler in the reader, before the response is delivered, so an
        // event that follows the response immediately is never dropped.
        let hook: ResultHook = Box::new(move |r: &Value| {
            if let Some(id) = sub_id(r) {
                inner.subs.write().unwrap_or_else(PoisonError::into_inner).insert(id, h);
            }
        });
        let p = event_type.map_or_else(|| json!({}), |t| json!({ "event_type": t }));
        let r = self
            .request_with_hook("subscribe_events", p, Some(hook))
            .await?;
        sub_id(&r).ok_or_else(|| anyhow::anyhow!("subscribe_events: bad result {r}"))
    }

    /// Register a service at runtime (after `initialize`).
    pub async fn register_service<F, Fut, R>(
        &self,
        desc: ServiceDesc,
        handler: F,
    ) -> anyhow::Result<()>
    where
        F: Fn(ServiceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<R>> + Send + 'static,
        R: Serialize + 'static,
    {
        let d = serde_json::to_value(&desc)?;
        self.on_service_with(desc, true, handler);
        self.request("register_service", d).await?;
        Ok(())
    }

    /// Read from the persistent per-plugin store.
    pub async fn store_get<T: DeserializeOwned>(&self, key: &str) -> anyhow::Result<Option<T>> {
        let mut v = self.request("store_get", json!({ "key": key })).await?;
        // The hub may answer with the raw value or `{ "value": ... }`.
        if let Some(o) = v.as_object() {
            if o.len() == 1 && o.contains_key("value") {
                v = o["value"].clone();
            }
        }
        if v.is_null() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_value(v)?))
    }

    /// Write to the persistent per-plugin store.
    pub async fn store_set<T: Serialize>(&self, key: &str, value: &T) -> anyhow::Result<()> {
        self.request("store_set", json!({ "key": key, "value": value }))
            .await?;
        Ok(())
    }

    /// Send a `log` notification to the hub.
    pub fn log(&self, level: Level, message: impl Into<String>) {
        self.notify(
            "log",
            json!({ "level": level.as_str(), "message": message.into() }),
        );
    }
    /// Log at debug level.
    pub fn debug(&self, m: impl Into<String>) {
        self.log(Level::Debug, m)
    }
    /// Log at info level.
    pub fn info(&self, m: impl Into<String>) {
        self.log(Level::Info, m)
    }
    /// Log at warn level.
    pub fn warn(&self, m: impl Into<String>) {
        self.log(Level::Warn, m)
    }
    /// Log at error level.
    pub fn error(&self, m: impl Into<String>) {
        self.log(Level::Error, m)
    }
}
