use super::*;

impl Engine {
    pub fn scripts(&self) -> Vec<Script> {
        let mut v: Vec<Script> = self.scripts.lock().values().map(|r| r.def.clone()).collect();
        v.sort_by(|a, b| a.alias.cmp(&b.alias));
        v
    }

    pub fn save_script(&self, mut s: Script) -> Result<Script> {
        if s.id.is_empty() {
            s.id = slugify(if s.alias.is_empty() { "script" } else { &s.alias });
        }
        s.id = slugify(&s.id);
        if s.alias.is_empty() {
            s.alias = s.id.replace('_', " ");
        }
        let s = self.resolve_script(&s)?;
        validate_run_limits(s.max, s.max_exceeded.as_deref())?;
        validate_actions(&s.sequence, "step")?;
        self.hub.storage.set(&format!("{K_SCRIPT}{}", s.id), &stored_script(&s))?;
        self.install_script(s.clone());
        Ok(s)
    }

    pub fn delete_script(&self, id: &str) -> Result<bool> {
        let existed = self.hub.storage.delete(&format!("{K_SCRIPT}{id}"))?;
        if let Some(mut rt) = self.scripts.lock().remove(id) {
            rt.stop();
        }
        self.hub.services.unregister("script", id);
        self.hub.states.remove(&format!("script.{id}"), Context::new());
        Ok(existed)
    }

    pub(super) fn install_script(&self, s: Script) {
        let entity_id = format!("script.{}", s.id);
        self.hub.services.set_owner(&entity_id, Arc::new(ScriptOwner(self.me.clone())));
        self.hub.registry.get_or_create_entity("script", Some(&s.id), &entity_id, None, None);
        let mut attrs = Map::new();
        attrs.insert("friendly_name".into(), json!(s.alias));
        if let Some(i) = &s.icon {
            attrs.insert("icon".into(), json!(i));
        }
        attrs.insert("fields".into(), Value::Object(s.fields.clone()));
        self.hub.set_state(&entity_id, "off", attrs, Context::new());
        // `script.<id>` service with fields as variables.
        let me = self.me.clone();
        let sid = s.id.clone();
        self.hub.services.register(
            // Scripts are member-callable (their steps' targets are checked); one named
            // `reload` keeps that name's configure level.
            crate::core::ServiceDesc {
                domain: "script".into(),
                service: s.id.clone(),
                name: s.alias.clone(),
                description: s.description.clone(),
                fields: s.fields.clone(),
                access: crate::core::services::unregistered_access("script", &s.id),
            },
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                let sid = sid.clone();
                Box::pin(async move {
                    let eng = me.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
                    eng.run_script_by(&sid, call.data, call.context, true, call.actor).await
                })
            }),
        );
        let mut scripts = self.scripts.lock();
        if let Some(mut rt) = scripts.remove(&s.id) {
            rt.stop();
        }
        scripts.insert(s.id.clone(), ScriptRuntime { def: s, runs: vec![], queue: Arc::default(), active: Arc::default() });
    }

    /// Run a script. `wait` = await completion (service call) vs fire-and-forget (turn_on).
    /// Follows the script's `mode` / `max` like automations: a call ignored by
    /// single mode or `max` is logged (at `max_exceeded`) and returns null; a run
    /// stopped by restart mode or `script.turn_off` returns null to a waiting caller.
    pub async fn run_script(&self, id: &str, vars_in: Map<String, Value>, ctx: Context, wait: bool) -> Result<Value> {
        self.run_script_by(id, vars_in, ctx, wait, None).await
    }

    /// [`Self::run_script`] started by a person / token: every step is authorized as
    /// `actor` (nested scripts and scenes too); a refused step stops the run with its
    /// error. From away without a fresh step-up, a script that unlocks / disarms / opens
    /// an entry is refused before it starts.
    pub async fn run_script_by(
        &self,
        id: &str,
        vars_in: Map<String, Value>,
        ctx: Context,
        wait: bool,
        actor: Option<Arc<crate::auth::Actor>>,
    ) -> Result<Value> {
        if let Some(a) = actor.as_ref().filter(|a| a.step_up.is_some()) {
            let seq = self.scripts.lock().get(id).map(|r| r.def.clone()).and_then(|d| self.resolve_script(&d).ok()).map(|d| d.sequence).unwrap_or_default();
            if let Some(action) = self.first_step_up(&seq) {
                a.require_step_up(&action)?;
            }
        }
        let eng = self.arc();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = {
            let mut scripts = self.scripts.lock();
            let rt = scripts.get_mut(id).ok_or_else(|| anyhow!("script {id} not found"))?;
            rt.runs.retain(|h| !h.is_finished());
            let s = rt.def.clone();
            match admit(&s.mode, s.max_runs(), &mut rt.runs, |h| h.abort()) {
                Admit::Busy => {
                    log_dropped(s.max_exceeded.as_deref(), &format!("script {id} ({}): already running (single mode), call ignored", s.alias));
                    return Ok(Value::Null);
                }
                Admit::Full => {
                    log_dropped(s.max_exceeded.as_deref(), &format!("script {id} ({}): already running {} times (max), call ignored", s.alias, s.max_runs()));
                    return Ok(Value::Null);
                }
                Admit::Run => {}
            }
            let (queue, active) = (rt.queue.clone(), rt.active.clone());
            let id2 = id.to_owned();
            let h = tokio::spawn(async move {
                let _turn = if s.mode == Mode::Queued { Some(queue.lock().await) } else { None };
                let r = eng.execute_script(&id2, s, vars_in, ctx, active, actor).await;
                if !wait {
                    if let Err(e) = &r {
                        tracing::warn!("script {id2} failed: {e:#}");
                    }
                }
                let _ = tx.send(r);
            });
            rt.runs.push(h.abort_handle());
            h
        };
        if !wait {
            return Ok(Value::Null);
        }
        // A caller that stops waiting (its own run was stopped) stops this run too.
        let _stop = AbortOnDrop(handle);
        rx.await.unwrap_or(Ok(Value::Null))
    }

    /// One script run (past its queue turn).
    pub(super) async fn execute_script(
        &self,
        id: &str,
        s: Script,
        vars_in: Map<String, Value>,
        ctx: Context,
        active: Arc<AtomicUsize>,
        actor: Option<Arc<crate::auth::Actor>>,
    ) -> Result<Value> {
        let hub = self.hub.clone();
        let entity_id = format!("script.{id}");
        let _running = ScriptRunning::start(hub.clone(), entity_id.clone(), ctx.clone(), active);
        let trace = Arc::new(Mutex::new(Trace::new(json!({ "platform": "script" }))));
        self.store_trace(&entity_id, trace.clone(), false);
        trace.lock().variables = vars_in.clone();
        let mut vars = vars_in;
        let runner = Runner { actor, ..Runner::new(hub, trace.clone(), ctx.child()) };
        let r = runner.run(&s.sequence, &mut vars, "sequence").await;
        {
            let mut t = trace.lock();
            t.finished = Some(Utc::now());
            t.outcome = if r.is_ok() { "finished".into() } else { "error".into() };
            if let Err(e) = &r {
                t.error = Some(format!("{e:#}"));
            }
        }
        r.map(|_| vars.get("response").cloned().unwrap_or(Value::Null))
    }
}

impl ScriptRuntime {
    /// Stop every run (running or queued).
    pub(super) fn stop(&mut self) {
        for h in self.runs.drain(..) {
            h.abort();
        }
    }
}

/// A script run past its queue turn: the entity is "on" from the first such run
/// until the last one ends (finished or stopped).
pub(super) struct ScriptRunning {
    hub: Arc<Hub>,
    entity_id: String,
    ctx: Context,
    active: Arc<AtomicUsize>,
}

impl ScriptRunning {
    pub(super) fn start(hub: Arc<Hub>, entity_id: String, ctx: Context, active: Arc<AtomicUsize>) -> Self {
        if active.fetch_add(1, Ordering::SeqCst) == 0 {
            if let Some(st) = hub.states.get(&entity_id) {
                hub.set_state(&entity_id, "on", st.attributes, ctx.clone());
            }
        }
        Self { hub, entity_id, ctx, active }
    }
}

impl Drop for ScriptRunning {
    fn drop(&mut self) {
        if self.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            if let Some(st) = self.hub.states.get(&self.entity_id) {
                self.hub.set_state(&self.entity_id, "off", st.attributes, self.ctx.clone());
            }
        }
    }
}
