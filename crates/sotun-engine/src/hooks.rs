//! WASM plugin hooks (M8): before and after hooks on model writes and workflow transitions.
//!
//! The server builds one [`PluginHost`] from the loaded apps (compiling every module once) and
//! registers it as a kernel resource. When the resource is absent the engine behaves exactly as
//! before. The handlers call [`before`] (may set fields, may refuse the write) and [`after`]
//! (observes only) around the store write; see `docs/plugins.md` for the ABI and the rules.
//!
//! A hook sees the record as the write would store it, in this order: create = the input fields;
//! update = the stored record with the patch applied; delete and restore = the stored record;
//! transition = the record after `accept`, `set`, the state change and `require`. Stored computed
//! fields are evaluated after the `before` hooks, so a hook's `set_field` feeds them.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sotun_kernel::Ctx;
use sotun_model::validate_plugins::is_plugin_code;
use sotun_model::{AppDef, ModelDef, OnFailure, Phase, PluginDef};
use sotun_store::{Access, ModelRef, Record, StoreHandle};
use sotun_types::{Error, FieldError, Result};
use sotun_wasm::{Backend, HookError, HookInput, Limits, ReadResult, RecordReader, Runtime};
use uuid::Uuid;

use crate::access::access_for;
use crate::common::user_of;

/// Longest message (characters) the engine passes on from a plugin.
const MAX_MESSAGE: usize = 500;

/// One compiled plugin with the settings of its definition.
struct Loaded {
    app: String,
    key: String,
    plugin: sotun_wasm::Plugin,
    limits: Limits,
    reads: Vec<String>,
    def: PluginDef,
    on_failure: OnFailure,
}

struct Hook {
    plugin: Arc<Loaded>,
    on: String,
    phase: Phase,
    run: String,
    writes: Vec<String>,
}

/// Every compiled plugin of every app, as a kernel resource.
pub struct PluginHost {
    /// `(app, model)` to its hooks, in definition order.
    hooks: HashMap<(String, String), Vec<Hook>>,
    apps: HashMap<String, Arc<AppDef>>,
    backend: Backend,
}

impl PluginHost {
    /// Compile the modules of all `plugins/` definitions. Any module that does not compile, or
    /// that lacks a hooked function, is reported with `plugin.module_invalid` and its path.
    pub fn new(apps: &[AppDef], backend: Backend) -> Result<Self> {
        let rt = Runtime::new(backend).map_err(|e| {
            Error::new(500, "plugin.runtime_unavailable")
                .detail(format!("the WASM runtime did not start: {e}"))
        })?;
        let mut hooks: HashMap<(String, String), Vec<Hook>> = HashMap::new();
        let mut errs: Vec<FieldError> = Vec::new();
        for app in apps {
            for (key, def) in &app.plugins {
                let at = format!("apps/{}/plugins/{key}.yaml/module", app.app);
                let Some(bytes) = def.wasm.as_ref() else {
                    errs.push(
                        FieldError::new(
                            at,
                            "plugin.module_missing",
                            "the module was not loaded".to_string(),
                        )
                        .hint("load the app from its folder so the loader reads plugins/<module>"),
                    );
                    continue;
                };
                let entries: Vec<&str> = def.hooks.iter().map(|h| h.run.as_str()).collect();
                let compiled = match rt.compile(bytes, &entries) {
                    Ok(c) => c,
                    Err(e) => {
                        errs.push(
                            FieldError::new(at, "plugin.module_invalid", e.to_string())
                                .hint("build the module against ABI 1 (docs/plugins.md)"),
                        );
                        continue;
                    }
                };
                let loaded = Arc::new(Loaded {
                    app: app.app.clone(),
                    key: key.clone(),
                    plugin: compiled,
                    limits: Limits {
                        fuel: def.limits.fuel(),
                        timeout: std::time::Duration::from_millis(def.limits.timeout_ms()),
                        memory_bytes: (def.limits.memory_mb() as usize) * 1024 * 1024,
                        max_reads: def.limits.max_reads(),
                    },
                    reads: def.reads.clone(),
                    def: def.clone(),
                    on_failure: def.on_failure,
                });
                for h in &def.hooks {
                    hooks
                        .entry((app.app.clone(), h.model.clone()))
                        .or_default()
                        .push(Hook {
                            plugin: loaded.clone(),
                            on: h.on.clone(),
                            phase: h.phase,
                            run: h.run.clone(),
                            writes: h.writes.clone(),
                        });
                }
            }
        }
        if !errs.is_empty() {
            return Err(Error::validation(errs));
        }
        Ok(Self {
            hooks,
            apps: apps
                .iter()
                .map(|a| (a.app.clone(), Arc::new(a.clone())))
                .collect(),
            backend,
        })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// True when no app declares a plugin.
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    fn find<'a>(
        &'a self,
        m: &ModelRef,
        op: &'a str,
        phase: Phase,
    ) -> impl Iterator<Item = &'a Hook> + 'a {
        self.hooks
            .get(&(m.app.clone(), m.model.clone()))
            .into_iter()
            .flatten()
            .filter(move |h| h.phase == phase && h.on == op)
    }
}

/// Everything a hook run needs from the handler that calls it.
pub(crate) struct Env<'a> {
    pub ctx: &'a Ctx,
    pub store: &'a StoreHandle,
    pub m: &'a ModelRef,
    pub model: &'a ModelDef,
    pub a: &'a Access,
}

/// The host, when plugins are configured and one of them hooks `op` of this model in `phase`.
pub(crate) fn host_for(ctx: &Ctx, m: &ModelRef, op: &str, phase: Phase) -> Option<Arc<PluginHost>> {
    let host = ctx.resource::<PluginHost>().ok()?;
    host.find(m, op, phase).next()?;
    Some(host)
}

/// The caller's own access to one model, used by `read_record`.
struct EngineReader {
    ctx: Ctx,
    store: Arc<StoreHandle>,
    app: Arc<AppDef>,
}

impl RecordReader for EngineReader {
    fn read<'a>(&'a self, model: &'a str, id: &'a str) -> BoxFuture<'a, ReadResult> {
        Box::pin(async move {
            let Some(def) = self.app.models.get(model) else {
                return ReadResult::NotFound;
            };
            let Ok(uid) = Uuid::parse_str(id) else {
                return ReadResult::NotFound;
            };
            let cap = format!("{}.{model}.get", self.app.app);
            let Ok(access) = access_for(&self.ctx, &cap, def) else {
                return ReadResult::Denied;
            };
            let m = ModelRef::new(self.app.app.clone(), model.to_string());
            match self.store.get(&self.ctx.principal, &m, uid, &access).await {
                Ok(rec) => ReadResult::Found(Value::Object(rec)),
                Err(e) if e.status == 403 => ReadResult::Denied,
                Err(e) if e.status == 404 => ReadResult::NotFound,
                Err(e) => {
                    tracing::warn!(model, error = %e, "plugin read_record failed");
                    ReadResult::NotFound
                }
            }
        })
    }
}

fn input_for(
    env: &Env<'_>,
    host: &PluginHost,
    hook: &Hook,
    op: &str,
    id: Option<Uuid>,
    record: &Record,
) -> Result<HookInput> {
    let store = env.ctx.resource::<StoreHandle>()?;
    let app = host
        .apps
        .get(&env.m.app)
        .cloned()
        .ok_or_else(Error::internal)?;
    let context = json!({
        "abi": sotun_wasm::ABI_VERSION,
        "app": env.m.app,
        "model": env.m.model,
        "op": op,
        "phase": hook.phase.as_str(),
        "plugin": format!("{}.{}", hook.plugin.app, hook.plugin.key),
        "id": id.map(|u| u.to_string()),
        "tenant": env.ctx.principal.tenant_id.map(|u| u.to_string()),
        "user": user_of(env.ctx),
    });
    Ok(HookInput {
        context,
        record: record.clone(),
        writable: (hook.phase == Phase::Before).then(|| hook.writes.clone()),
        readable_models: hook.plugin.reads.clone(),
        reader: Some(Arc::new(EngineReader {
            ctx: env.ctx.clone(),
            store,
            app,
        })),
    })
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_MESSAGE).collect()
}

/// A plugin error as a located field error: the code gets the `plugin.` prefix, the message comes
/// from the plugin's `errors:` catalogue (English), else from the guest, else it is the code.
fn field_error(hook: &Hook, model: &ModelDef, e: &HookError) -> FieldError {
    let code = if is_plugin_code(&e.code) {
        e.code.clone()
    } else {
        let c = format!("plugin.{}", e.code);
        if is_plugin_code(&c) {
            c
        } else {
            "plugin.rejected".to_string()
        }
    };
    let message = hook
        .plugin
        .def
        .errors
        .get(&code)
        .map(|m| m.get("en").to_string())
        .filter(|m| !m.is_empty())
        .or_else(|| Some(clip(&e.message)).filter(|m| !m.is_empty()))
        .unwrap_or_else(|| code.clone());
    let path = if model.fields.contains_key(&e.field) {
        format!("/fields/{}", e.field)
    } else {
        String::new()
    };
    FieldError::new(path, code, message)
}

fn failed(hook: &Hook, why: &sotun_wasm::Failure) -> Error {
    Error::new(500, "plugin.failed").detail(format!(
        "plugin `{}.{}` could not run `{}`: {why}",
        hook.plugin.app, hook.plugin.key, hook.run
    ))
}

/// Run the `before` hooks of `op`. `record` is what the hooks see and is updated with what they
/// set; `patch` receives the same values (it is what the handler writes); `engine` collects the
/// names of those fields so the store accepts them (they bypass the caller's write mask, as the
/// stored computed fields do). Returns 422 `validation.failed` when a hook refuses the write.
pub(crate) async fn before(
    env: &Env<'_>,
    op: &str,
    id: Option<Uuid>,
    record: &mut Record,
    patch: &mut Record,
    engine: &mut Vec<String>,
) -> Result<()> {
    let Some(host) = host_for(env.ctx, env.m, op, Phase::Before) else {
        return Ok(());
    };
    for hook in host.find(env.m, op, Phase::Before) {
        let input = input_for(env, &host, hook, op, id, record)?;
        let out = match hook
            .plugin
            .plugin
            .call(&hook.run, &hook.plugin.limits, input)
            .await
        {
            Ok(o) => o,
            Err(f) => {
                tracing::warn!(plugin = %hook.plugin.key, hook = %hook.run, error = %f, "plugin hook failed");
                if hook.plugin.on_failure == OnFailure::Skip {
                    continue;
                }
                return Err(failed(hook, &f));
            }
        };
        if out.aborted() {
            let mut errs: Vec<FieldError> = out
                .errors
                .iter()
                .map(|e| field_error(hook, env.model, e))
                .collect();
            if errs.is_empty() {
                errs.push(FieldError::new(
                    "",
                    "plugin.rejected",
                    format!("the plugin refused the change (status {})", out.status),
                ));
            }
            return Err(Error::validation(errs));
        }
        for (k, v) in out.patch {
            record.insert(k.clone(), v.clone());
            patch.insert(k.clone(), v);
            if !engine.contains(&k) {
                engine.push(k);
            }
        }
    }
    Ok(())
}

/// Run the `after` hooks of `op` on the stored record. Nothing here can fail the write: errors,
/// traps and limit overruns are logged.
pub(crate) async fn after(env: &Env<'_>, op: &str, id: Option<Uuid>, record: &Record) {
    let Some(host) = host_for(env.ctx, env.m, op, Phase::After) else {
        return;
    };
    for hook in host.find(env.m, op, Phase::After) {
        let input = match input_for(env, &host, hook, op, id, record) {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(plugin = %hook.plugin.key, error = %e, "plugin hook not run");
                continue;
            }
        };
        match hook
            .plugin
            .plugin
            .call(&hook.run, &hook.plugin.limits, input)
            .await
        {
            Ok(out) if out.aborted() => {
                tracing::warn!(plugin = %hook.plugin.key, hook = %hook.run, status = out.status, errors = out.errors.len(), "after hook reported a problem (ignored)");
            }
            Ok(_) => {}
            Err(f) => {
                tracing::warn!(plugin = %hook.plugin.key, hook = %hook.run, error = %f, "after hook failed (ignored)");
            }
        }
    }
}

/// Does any `before` hook exist for this op? (Handlers use it to skip fetching the record.)
pub(crate) fn wants_before(ctx: &Ctx, m: &ModelRef, op: &str) -> bool {
    host_for(ctx, m, op, Phase::Before).is_some()
}
