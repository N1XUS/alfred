//! The JSON-RPC core: requests, the run loop and dispatch of hub calls.

use crate::*;

impl Plugin {
    // ------------------------------------------------------------------ JSON-RPC core

    /// Send a raw request to the hub and await the result.
    pub async fn request(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.request_with_hook(method, params, None).await
    }

    pub(crate) async fn request_with_hook(
        &self,
        method: &str,
        params: Value,
        on_result: Option<ResultHook>,
    ) -> anyhow::Result<Value> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, Pending { tx, on_result });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let timeout = *self.inner.request_timeout.read().unwrap_or_else(PoisonError::into_inner);
        let res = tokio::time::timeout(timeout, rx).await;
        self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        match res {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(e.into()),
            Ok(Err(_)) => Err(anyhow::anyhow!("plugin is shutting down ({method})")),
            Err(_) => Err(anyhow::anyhow!("timeout waiting for hub reply to {method}")),
        }
    }

    /// Send a raw notification to the hub.
    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub(crate) fn send(&self, msg: Value) {
        let _ = self.inner.out_tx.send(Out::Line(msg.to_string()));
    }

    pub(crate) async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.inner.out_tx.send(Out::Flush(tx)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), rx).await;
        }
    }

    /// Trigger a graceful shutdown (runs `on_shutdown` hooks, then `run` returns).
    pub fn shutdown(&self) {
        let p = self.clone();
        tokio::spawn(async move { p.stop(Ok(())).await });
    }

    pub(crate) async fn stop(&self, result: Result<(), String>) {
        if self.inner.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        let hooks: Vec<HookFn> = self.inner.shutdown_hooks.read().unwrap_or_else(PoisonError::into_inner).clone();
        for h in hooks {
            let _ = tokio::time::timeout(Duration::from_secs(4), h()).await;
        }
        self.flush().await;
        self.inner.stop_tx.send_replace(Some(result));
    }

    /// Run the plugin: read requests from stdin until `shutdown`, EOF or SIGTERM.
    ///
    /// `init(plugin, config)` runs once, right after the `initialize` request
    /// has been answered — register your entities and start background tasks
    /// there. If it returns an error the plugin exits and `run` returns it.
    pub async fn run<F, Fut>(&self, init: F) -> anyhow::Result<()>
    where
        F: FnOnce(Plugin, Value) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let mut out_rx = self
            .inner
            .out_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(|| anyhow::anyhow!("Plugin::run called twice"))?;

        // Writer: the only place that touches stdout.
        tokio::spawn(async move {
            let mut stdout = tokio::io::stdout();
            while let Some(msg) = out_rx.recv().await {
                match msg {
                    Out::Line(mut l) => {
                        l.push('\n');
                        if stdout.write_all(l.as_bytes()).await.is_err() {
                            break;
                        }
                        let _ = stdout.flush().await;
                    }
                    Out::Flush(tx) => {
                        let _ = stdout.flush().await;
                        let _ = tx.send(());
                    }
                }
            }
        });

        // Reader: a plain thread so a blocked stdin read never keeps the
        // runtime alive after we are done.
        let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
        std::thread::Builder::new()
            .name("alfred-plugin-stdin".into())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
            })?;

        let mut stop_rx = self.inner.stop_tx.subscribe();
        let mut init = Some(init);

        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

        loop {
            #[cfg(unix)]
            let term = sigterm.recv();
            #[cfg(not(unix))]
            let term = std::future::pending::<Option<()>>();

            tokio::select! {
                line = line_rx.recv() => match line {
                    Some(line) if line.trim().is_empty() => {}
                    Some(line) => self.handle_line(&line, &mut init),
                    None => { // EOF: hub is gone
                        let p = self.clone();
                        tokio::spawn(async move { p.stop(Ok(())).await });
                    }
                },
                _ = term => {
                    let p = self.clone();
                    tokio::spawn(async move { p.stop(Ok(())).await });
                }
                _ = tokio::signal::ctrl_c() => {
                    let p = self.clone();
                    tokio::spawn(async move { p.stop(Ok(())).await });
                }
                r = stop_rx.changed() => {
                    if r.is_err() { break; }
                    let result = stop_rx.borrow().clone();
                    if let Some(result) = result {
                        // Fail pending requests so awaiting tasks don't hang.
                        self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).clear();
                        return result.map_err(anyhow::Error::msg);
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn handle_line<F, Fut>(&self, line: &str, init: &mut Option<F>)
    where
        F: FnOnce(Plugin, Value) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                self.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }));
                return;
            }
        };
        let id = msg.get("id").cloned().filter(|v| !v.is_null());
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            match (method, id) {
                ("initialize", Some(id)) => {
                    *self.inner.config.write().unwrap_or_else(PoisonError::into_inner) =
                        params.get("config").cloned().unwrap_or_else(|| json!({}));
                    let s = |k: &str| params.get(k).and_then(Value::as_str).map(str::to_string);
                    *self.inner.plugin_id.write().unwrap_or_else(PoisonError::into_inner) = s("plugin_id");
                    *self.inner.config_dir.write().unwrap_or_else(PoisonError::into_inner) = s("config_dir");
                    *self.inner.hub_version.write().unwrap_or_else(PoisonError::into_inner) = s("hub_version");
                    *self.inner.hub_api.write().unwrap_or_else(PoisonError::into_inner) = params.get("api").and_then(Value::as_u64).unwrap_or(1) as u32;
                    let services: Vec<ServiceDesc> = self
                        .inner
                        .services
                        .read()
                        .unwrap_or_else(PoisonError::into_inner)
                        .values()
                        .filter(|e| e.announce)
                        .map(|e| e.desc.clone())
                        .collect();
                    // Answer first, then run init: registering entities inside
                    // init never depends on the hub accepting requests early.
                    self.send(
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "services": services } }),
                    );
                    if let Some(init) = init.take() {
                        let p = self.clone();
                        let config = self.config();
                        tokio::spawn(async move {
                            if let Err(e) = init(p.clone(), config).await {
                                p.error(format!("init failed: {e:#}"));
                                p.stop(Err(format!("init failed: {e:#}"))).await;
                            }
                        });
                    }
                }
                ("shutdown", Some(id)) => {
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                    let p = self.clone();
                    tokio::spawn(async move { p.stop(Ok(())).await });
                }
                ("call_service", Some(id)) => {
                    let p = self.clone();
                    tokio::spawn(async move {
                        let reply = match p.dispatch_service(params).await {
                            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                            Err(e) => {
                                let err = match e.downcast::<RpcError>() {
                                    Ok(r) => r,
                                    Err(e) => RpcError::new(SERVER_ERROR, format!("{e:#}")),
                                };
                                json!({ "jsonrpc": "2.0", "id": id, "error": err })
                            }
                        };
                        p.send(reply);
                    });
                }
                ("ping", Some(id)) => {
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))
                }
                (m @ ("setup_entry" | "unload_entry" | "flow_start" | "flow_step" | "diagnostics"), Some(id)) => {
                    let p = self.clone();
                    let m = m.to_owned();
                    tokio::spawn(async move {
                        let reply = match p.dispatch_v2(&m, params).await {
                            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                            Err(e) => {
                                let err = match e.downcast::<RpcError>() {
                                    Ok(r) => r,
                                    Err(e) => RpcError::new(SERVER_ERROR, format!("{e:#}")),
                                };
                                json!({ "jsonrpc": "2.0", "id": id, "error": err })
                            }
                        };
                        p.send(reply);
                    });
                }
                ("flow_abort", None) => {
                    if let Some(f) = params.get("flow_id").and_then(Value::as_str) {
                        self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).remove(f);
                    }
                }
                (m, Some(id)) => {
                    let err = RpcError::new(METHOD_NOT_FOUND, format!("method not found: {m}"));
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "error": err }));
                }
                ("event", None) => {
                    let sub = params.get("subscription").and_then(Value::as_u64);
                    let h = sub.and_then(|s| self.inner.subs.read().unwrap_or_else(PoisonError::into_inner).get(&s).cloned());
                    if let Some(h) = h {
                        let ev = params.get("event").cloned().unwrap_or(Value::Null);
                        tokio::spawn(h(ev));
                    }
                }
                ("config_updated", None) => {
                    let cfg = params.get("config").cloned().unwrap_or_else(|| json!({}));
                    *self.inner.config.write().unwrap_or_else(PoisonError::into_inner) = cfg.clone();
                    let hooks: Vec<ConfigFn> = self.inner.config_hooks.read().unwrap_or_else(PoisonError::into_inner).clone();
                    tokio::spawn(async move {
                        for h in hooks {
                            h(cfg.clone()).await;
                        }
                    });
                }
                _ => {}
            }
            return;
        }

        // Response to one of our requests.
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(p) = self.inner.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&id) else {
            return;
        };
        let res = match msg.get("error").filter(|e| !e.is_null()) {
            Some(e) => Err(serde_json::from_value(e.clone())
                .unwrap_or_else(|_| RpcError::new(SERVER_ERROR, e.to_string()))),
            None => {
                let v = msg.get("result").cloned().unwrap_or(Value::Null);
                if let Some(hook) = p.on_result {
                    hook(&v);
                }
                Ok(v)
            }
        };
        let _ = p.tx.send(res);
    }

    pub(crate) async fn dispatch_v2(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let not_handled = |what: &str| RpcError::new(METHOD_NOT_FOUND, format!("plugin has no {what} handler"));
        match method {
            "setup_entry" => {
                let entry: Entry = serde_json::from_value(params).map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad setup_entry params: {e}")))?;
                let h = self.inner.setup_entry.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| not_handled("on_setup_entry"))?;
                h(entry.clone()).await?;
                self.inner.entries.write().unwrap_or_else(PoisonError::into_inner).insert(entry.entry_id.clone(), entry);
                Ok(json!({}))
            }
            "unload_entry" => {
                let id = params.get("entry_id").and_then(Value::as_str).unwrap_or_default();
                let entry = self.inner.entries.write().unwrap_or_else(PoisonError::into_inner).remove(id);
                let h = self.inner.unload_entry.read().unwrap_or_else(PoisonError::into_inner).clone();
                if let (Some(e), Some(h)) = (entry, h) {
                    h(e).await?;
                }
                Ok(json!({}))
            }
            "flow_start" | "flow_step" => {
                let h = self.inner.flow.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| not_handled("on_flow"))?;
                let flow_id = params.get("flow_id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let entries = params.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
                let (source, discovery, context, entry) = if method == "flow_start" {
                    let src = params.get("source").and_then(Value::as_str).unwrap_or("user").to_owned();
                    let disc = params.get("discovery").and_then(Value::as_object).cloned().unwrap_or_default();
                    let ctx = Arc::new(Mutex::new(Map::new()));
                    let entry = params.get("entry").filter(|e| e.is_object()).and_then(|e| serde_json::from_value::<Entry>(e.clone()).ok());
                    self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).insert(flow_id.clone(), (src.clone(), disc.clone(), ctx.clone(), entry.clone()));
                    (src, disc, ctx, entry)
                } else {
                    self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).get(&flow_id).cloned().ok_or_else(|| RpcError::new(INVALID_PARAMS, "unknown flow (plugin restarted?)"))?
                };
                let first = if method == "flow_start" { "user" } else { "" };
                let step_id = params.get("step_id").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(first).to_owned();
                let input = params.get("input").and_then(Value::as_object).cloned();
                let r = h(Flow { flow_id: flow_id.clone(), source, step_id, input, discovery, entries, context, entry }).await?;
                if matches!(r, FlowResult::CreateEntry { .. } | FlowResult::Abort { .. }) {
                    self.inner.flows.lock().unwrap_or_else(PoisonError::into_inner).remove(&flow_id);
                }
                Ok(serde_json::to_value(r)?)
            }
            "diagnostics" => {
                let entry = params.get("entry_id").and_then(Value::as_str).and_then(|id| self.inner.entries.read().unwrap_or_else(PoisonError::into_inner).get(id).cloned());
                let h = self.inner.diagnostics.read().unwrap_or_else(PoisonError::into_inner).clone();
                match h {
                    Some(h) => h(entry).await,
                    None => Ok(json!({})),
                }
            }
            m => Err(RpcError::new(METHOD_NOT_FOUND, format!("method not found: {m}")).into()),
        }
    }

    pub(crate) async fn dispatch_service(&self, params: Value) -> anyhow::Result<Value> {
        let mut call: ServiceCall = serde_json::from_value(params)
            .map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad call_service params: {e}")))?;
        if call.data.is_null() {
            call.data = json!({});
        }
        let handler = {
            let services = self.inner.services.read().unwrap_or_else(PoisonError::into_inner);
            services
                .get(&(call.domain.clone(), call.service.clone()))
                .or_else(|| services.get(&(call.domain.clone(), "*".to_string())))
                .map(|e| e.handler.clone())
        };
        let handler = handler.ok_or_else(|| {
            RpcError::new(
                METHOD_NOT_FOUND,
                format!(
                    "service not handled by plugin: {}.{}",
                    call.domain, call.service
                ),
            )
        })?;
        handler(call).await
    }
}

pub(crate) fn sub_id(r: &Value) -> Option<u64> {
    r.get("subscription")
        .and_then(Value::as_u64)
        .or_else(|| r.as_u64())
}
