//! # sotun-kernel
//!
//! The kernel owns four things and names no feature:
//!
//! 1. **Capability registry + command bus**: a capability is a named, typed operation defined
//!    once (`<owner>.<aggregate>.<verb>`). Every door (HTTP, MCP, CLI, AI) calls
//!    [`Kernel::execute`]; the doors are generated from the registry, nothing is wired by name.
//! 2. **Event bus**: past-tense, owner-namespaced, versioned events (`sotun.record.created.v1`).
//!    Subscribers are registered by plugins; realtime SSE is just one subscriber.
//! 3. **Extension-point registry**: named points with `Add` (many) or `Exclusive` (one per key)
//!    mode; plugins contribute typed values (validation hooks, field types, notifiers, ...).
//! 4. **Resources**: typed shared services (DB pool, file store, ...) handed to handlers.
//!
//! Plugins implement [`Plugin`]. `build` registers contributions through the [`Registrar`] and does
//! no I/O; the registrar enforces the owner prefix on every key (rule M3: one owner per key).
//!
//! Authorization: every `execute` passes through the [`Authorizer`] resource (default deny when
//! none is installed, see [`KernelBuilder::build`]).

pub mod abi;
mod dynamic;
mod events;
mod extensions;
pub mod manifest;
pub mod module;
mod resources;
pub mod traits;

pub use dynamic::guard;

pub use events::{Event, EventBus, EventHandler, event_handler};
pub use extensions::{ExtensionMode, ExtensionRegistry};
pub use resources::Resources;
pub use sotun_types::{CredentialKind, Door, Error, FieldError, Principal, Result};

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Effect level of a capability (Blueprint 6.3). A `Read` handler must not write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Read,
    Draft,
    Post,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapKind {
    Command,
    Query,
}

/// Static description of one capability. Doors render it: MCP tools, OpenAPI operations,
/// CLI sub-commands and the AI tool list all come from these fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityDescriptor {
    /// `<owner>.<aggregate>.<verb>`, e.g. `sotun.tenant.create`. Breaking change = new id (`.v2`).
    pub id: String,
    pub kind: CapKind,
    pub tier: Tier,
    /// One-line summary for humans and agents.
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema of the input object.
    pub input_schema: Value,
    /// JSON Schema of the output (informational).
    #[serde(default)]
    pub output_schema: Value,
    /// Doors that may call it. `Internal` is implied for every capability.
    pub expose: Vec<Door>,
    /// Safe to repeat with the same input (or keyed by an idempotency key).
    pub idempotent: bool,
    /// Needs an active tenant in the principal.
    pub tenant_scoped: bool,
    /// Plugin id that registered it (filled by the registrar).
    #[serde(default)]
    pub owner: String,
}

impl CapabilityDescriptor {
    /// Convenience constructor: a query exposed on HTTP, MCP and CLI.
    pub fn query(id: &str, title: &str, input_schema: Value) -> Self {
        Self {
            id: id.into(),
            kind: CapKind::Query,
            tier: Tier::Read,
            title: title.into(),
            description: String::new(),
            input_schema,
            output_schema: Value::Null,
            expose: vec![Door::Http, Door::Mcp, Door::Cli],
            idempotent: true,
            tenant_scoped: true,
            owner: String::new(),
        }
    }
    /// Convenience constructor: a command exposed on HTTP, MCP and CLI.
    pub fn command(id: &str, title: &str, tier: Tier, input_schema: Value) -> Self {
        Self {
            kind: CapKind::Command,
            tier,
            idempotent: false,
            ..Self::query(id, title, input_schema)
        }
    }
    pub fn describe(mut self, d: &str) -> Self {
        self.description = d.into();
        self
    }
    pub fn global(mut self) -> Self {
        self.tenant_scoped = false;
        self
    }
    pub fn idempotent(mut self) -> Self {
        self.idempotent = true;
        self
    }
    pub fn expose(mut self, doors: &[Door]) -> Self {
        self.expose = doors.to_vec();
        self
    }
    pub fn exposed_on(&self, door: Door) -> bool {
        door == Door::Internal || self.expose.contains(&door)
    }
}

/// Per-call context. Built by a door from a verified credential, never from client input.
#[derive(Clone)]
pub struct Ctx {
    pub principal: Principal,
    pub door: Door,
    /// Client-chosen key that makes a command safe to retry.
    pub idempotency_key: Option<String>,
    /// Correlation id for logs and audit rows.
    pub request_id: String,
    /// Set only by the sync push: the write replays a client operation (see `WriteStamp`).
    pub stamp: Option<sotun_types::WriteStamp>,
    /// Public id of the caller's login session, set by the HTTP door only.
    pub session: Option<String>,
    kernel: Kernel,
}

impl Ctx {
    pub fn new(kernel: &Kernel, principal: Principal, door: Door) -> Self {
        Self {
            principal,
            door,
            idempotency_key: None,
            request_id: uuid::Uuid::now_v7().to_string(),
            stamp: None,
            session: None,
            kernel: kernel.clone(),
        }
    }
    pub fn with_idempotency_key(mut self, key: Option<String>) -> Self {
        self.idempotency_key = key;
        self
    }
    /// Mark the call as a replay of a client operation (sync push).
    pub fn with_stamp(mut self, stamp: Option<sotun_types::WriteStamp>) -> Self {
        self.stamp = stamp;
        self
    }
    /// Which login session this call came from (`None` for tokens and non-HTTP doors).
    pub fn with_session(mut self, session: Option<String>) -> Self {
        self.session = session;
        self
    }
    pub fn kernel(&self) -> &Kernel {
        &self.kernel
    }
    /// Typed shared service, e.g. `ctx.resource::<sqlx::PgPool>()`.
    pub fn resource<T: Send + Sync + 'static>(&self) -> Result<Arc<T>> {
        self.kernel.resource::<T>()
    }
    /// A derived context for an event handler or nested call (`Internal` door, same principal).
    /// It never inherits the sync stamp: a handler's own writes are server writes.
    pub fn internal(&self) -> Ctx {
        Ctx {
            door: Door::Internal,
            stamp: None,
            ..self.clone()
        }
    }
}

pub type HandlerFn = Arc<dyn Fn(Ctx, Value) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// Wrap an async fn into a handler: `handler(|ctx, input| async move { ... })`.
pub fn handler<F, Fut>(f: F) -> HandlerFn
where
    F: Fn(Ctx, Value) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Value>> + Send + 'static,
{
    Arc::new(move |ctx, input| Box::pin(f(ctx, input)))
}

/// Decides whether a principal may run a capability. Installed as a resource by the app
/// (`sotun-authz` provides the policy-engine implementation).
pub trait Authorizer: Send + Sync + 'static {
    fn authorize(&self, ctx: &Ctx, cap: &CapabilityDescriptor) -> Result<()>;
}

/// Allows everything. Only for local CLI tools and tests.
pub struct AllowAll;
impl Authorizer for AllowAll {
    fn authorize(&self, _: &Ctx, _: &CapabilityDescriptor) -> Result<()> {
        Ok(())
    }
}

/// Plugin manifest: identity and declared dependencies. Plugins never import each other; a
/// plugin may only call capabilities of `sotun` (core) or of plugins listed in `depends_on`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Owner prefix for every key it registers, e.g. `sotun`, `auth`, `crm`.
    pub id: String,
    pub version: String,
    pub title: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

/// A unit of contribution. Core platform crates are plugins too.
pub trait Plugin: Send + Sync + 'static {
    fn manifest(&self) -> Manifest;
    /// Register contributions. No I/O here.
    fn build(&self, r: &mut Registrar) -> Result<()>;
}

/// Collects contributions of one plugin and stamps its owner id on them.
pub struct Registrar<'a> {
    owner: String,
    state: &'a mut BuildState,
}

#[derive(Default)]
struct BuildState {
    caps: BTreeMap<String, (CapabilityDescriptor, HandlerFn)>,
    events: Vec<(String, String, EventHandler)>,
    extensions: ExtensionRegistry,
    errors: Vec<FieldError>,
}

impl Registrar<'_> {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    fn check_prefix(&mut self, kind: &str, key: &str) -> bool {
        let ok = key.starts_with(&format!("{}.", self.owner));
        if !ok {
            self.state.errors.push(
                FieldError::new(
                    format!("/plugins/{}/{kind}/{key}", self.owner),
                    "kernel.owner_prefix",
                    format!(
                        "{kind} `{key}` must start with the owner prefix `{}.`",
                        self.owner
                    ),
                )
                .hint("rename the key or register it from the owning plugin"),
            );
        }
        ok
    }

    /// Register a capability. The id must start with `<owner>.`.
    pub fn capability(&mut self, mut desc: CapabilityDescriptor, h: HandlerFn) {
        if !self.check_prefix("capability", &desc.id) {
            return;
        }
        desc.owner = self.owner.clone();
        if self.state.caps.contains_key(&desc.id) {
            self.state.errors.push(FieldError::new(
                format!("/capabilities/{}", desc.id),
                "kernel.duplicate_capability",
                "capability registered twice",
            ));
            return;
        }
        self.state.caps.insert(desc.id.clone(), (desc, h));
    }

    /// Subscribe to events whose kind starts with `pattern` (`"sotun.record."`, or `"*"`).
    pub fn on_event(&mut self, name: &str, pattern: &str, h: EventHandler) {
        self.state
            .events
            .push((format!("{}.{name}", self.owner), pattern.to_string(), h));
    }

    /// Declare an extension point owned by this plugin (`<owner>.<point>`).
    pub fn extension_point(&mut self, point: &str, mode: ExtensionMode) {
        if self.check_prefix("extension point", point) {
            self.state.extensions.declare(point, mode, &self.owner);
        }
    }

    /// Contribute a typed value to an extension point. The key must carry this plugin's prefix.
    pub fn extend<T: Send + Sync + 'static>(&mut self, point: &str, key: &str, value: T) {
        if !self.check_prefix("extension key", key) {
            return;
        }
        self.state
            .extensions
            .add(point, key, &self.owner, Arc::new(value));
    }
}

/// Builder: collect plugins and resources, then validate everything once.
#[derive(Default)]
pub struct KernelBuilder {
    plugins: Vec<Box<dyn Plugin>>,
    resources: Resources,
    authorizer: Option<Arc<dyn Authorizer>>,
}

impl KernelBuilder {
    pub fn plugin(mut self, p: impl Plugin) -> Self {
        self.plugins.push(Box::new(p));
        self
    }
    pub fn resource<T: Send + Sync + 'static>(mut self, value: T) -> Self {
        self.resources.insert(value);
        self
    }
    pub fn resource_arc<T: Send + Sync + 'static>(mut self, value: Arc<T>) -> Self {
        self.resources.insert_arc(value);
        self
    }
    pub fn authorizer(mut self, a: impl Authorizer) -> Self {
        self.authorizer = Some(Arc::new(a));
        self
    }

    /// Validate and freeze. Fails with `kernel.build_failed` listing every problem (owner prefix,
    /// duplicates, unknown extension points, exclusive conflicts, missing dependencies).
    pub fn build(self) -> Result<Kernel> {
        let mut state = BuildState::default();
        let manifests: Vec<Manifest> = self.plugins.iter().map(|p| p.manifest()).collect();
        let ids: std::collections::HashSet<&str> =
            manifests.iter().map(|m| m.id.as_str()).collect();
        for m in &manifests {
            for d in &m.depends_on {
                if !ids.contains(d.as_str()) {
                    state.errors.push(
                        FieldError::new(
                            format!("/plugins/{}/depends_on", m.id),
                            "kernel.missing_dependency",
                            format!("plugin `{}` needs `{d}`", m.id),
                        )
                        .hint("add the dependency plugin to the kernel builder"),
                    );
                }
            }
        }
        for (p, m) in self.plugins.iter().zip(&manifests) {
            let mut r = Registrar {
                owner: m.id.clone(),
                state: &mut state,
            };
            if let Err(e) = p.build(&mut r) {
                state.errors.push(FieldError::new(
                    format!("/plugins/{}", m.id),
                    e.code,
                    e.detail.unwrap_or_default(),
                ));
            }
        }
        // Contributions are checked after every plugin ran, so plugin order does not matter.
        let ext_errors = state.extensions.validate();
        state.errors.extend(ext_errors);
        if !state.errors.is_empty() {
            return Err(Error::new(500, "kernel.build_failed").with_errors(state.errors));
        }
        let authorizer = self.authorizer.unwrap_or_else(|| Arc::new(DenyAll));
        Ok(Kernel {
            inner: Arc::new(Inner {
                caps: state.caps,
                bus: EventBus::new(state.events),
                extensions: state.extensions,
                resources: self.resources,
                authorizer,
                manifests,
                modules: Default::default(),
            }),
        })
    }
}

struct DenyAll;
impl Authorizer for DenyAll {
    fn authorize(&self, _: &Ctx, _: &CapabilityDescriptor) -> Result<()> {
        Err(Error::forbidden("authz.no_authorizer")
            .detail("the kernel was built without an authorizer"))
    }
}

struct Inner {
    caps: BTreeMap<String, (CapabilityDescriptor, HandlerFn)>,
    bus: EventBus,
    extensions: ExtensionRegistry,
    resources: Resources,
    authorizer: Arc<dyn Authorizer>,
    manifests: Vec<Manifest>,
    modules: dynamic::DynamicTable,
}

/// Cheap to clone handle.
#[derive(Clone)]
pub struct Kernel {
    inner: Arc<Inner>,
}

/// Global capabilities a workspace-pinned API token may still call: they reveal nothing beyond
/// the token's own identity.
const PINNED_GLOBAL_CAPS: &[&str] = &["sotun.system.ping", "sotun.me.whoami"];

impl Kernel {
    pub fn builder() -> KernelBuilder {
        KernelBuilder::default()
    }

    /// Run a capability: door check, tenant check, authorization, then the handler.
    pub async fn execute(&self, ctx: Ctx, id: &str, input: Value) -> Result<Value> {
        if let Some((desc, h)) = self.inner.caps.get(id) {
            self.gate(&ctx, id, desc)?;
            let span = Self::span(&ctx, id);
            return tracing::Instrument::instrument(h(ctx, input), span).await;
        }
        let entry = self
            .inner
            .modules
            .get(id)
            .ok_or_else(|| Self::unknown(id))?;
        self.gate(&ctx, id, &entry.0)?;
        let span = Self::span(&ctx, id);
        tracing::Instrument::instrument(guard(&entry.1, ctx, input), span).await
    }

    fn gate(&self, ctx: &Ctx, id: &str, desc: &CapabilityDescriptor) -> Result<()> {
        Self::admit(ctx, id, desc)?;
        self.inner.authorizer.authorize(ctx, desc)
    }

    fn span(ctx: &Ctx, id: &str) -> tracing::Span {
        tracing::info_span!("cap", id = %id, door = ctx.door.as_str(), rid = %ctx.request_id)
    }

    fn unknown(id: &str) -> Error {
        Error::not_found("kernel.unknown_capability").detail(format!("no capability `{id}`"))
    }

    /// Add or replace the capabilities of a runtime module, all or nothing. A module can never
    /// take the owner prefix of a built-in plugin.
    pub fn set_module(
        &self,
        owner: &str,
        caps: Vec<(CapabilityDescriptor, HandlerFn)>,
    ) -> Result<()> {
        let reserved: Vec<&str> = self.inner.manifests.iter().map(|m| m.id.as_str()).collect();
        self.inner.modules.set(owner, &reserved, caps)
    }

    pub fn remove_module(&self, owner: &str) {
        self.inner.modules.remove(owner)
    }

    /// Built-in and module capabilities visible on a door, sorted by id. Doors that must show
    /// modules loaded after boot use this one.
    pub fn capabilities_snapshot(&self, door: Door) -> Vec<CapabilityDescriptor> {
        let mut all: Vec<CapabilityDescriptor> =
            self.capabilities(door).into_iter().cloned().collect();
        all.extend(
            self.inner
                .modules
                .descriptors()
                .into_iter()
                .filter(|d| d.exposed_on(door)),
        );
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all
    }

    /// One descriptor, built-in or module.
    pub fn describe(&self, id: &str) -> Option<CapabilityDescriptor> {
        self.capability(id)
            .cloned()
            .or_else(|| self.inner.modules.get(id).map(|e| e.0.clone()))
    }

    /// The door and authorization checks of [`Kernel::execute`] without running the handler:
    /// may this caller run `id` at all? Row scopes and field masks stay with the handler.
    pub fn check_access(&self, ctx: &Ctx, id: &str) -> Result<()> {
        if let Some((desc, _)) = self.inner.caps.get(id) {
            return self.gate(ctx, id, desc);
        }
        let entry = self
            .inner
            .modules
            .get(id)
            .ok_or_else(|| Self::unknown(id))?;
        self.gate(ctx, id, &entry.0)
    }

    /// The gates in front of the authorizer, shared by [`Kernel::execute`] and
    /// [`Kernel::check_access`]: door, workspace pin, admin tier, active workspace.
    fn admit(ctx: &Ctx, id: &str, desc: &CapabilityDescriptor) -> Result<()> {
        if !desc.exposed_on(ctx.door) {
            return Err(Error::forbidden("kernel.door_not_allowed")
                .detail(format!("`{id}` is not exposed on {}", ctx.door.as_str())));
        }
        // A token pinned to one workspace stays there, whatever door built the principal.
        if let Some(pin) = ctx.principal.pinned_tenant {
            let ok = if desc.tenant_scoped {
                ctx.principal.tenant_id == Some(pin)
            } else {
                PINNED_GLOBAL_CAPS.contains(&id)
            };
            if !ok {
                return Err(Error::forbidden("auth.token_pinned").detail(format!(
                    "this API token is pinned to one workspace and cannot run `{id}` here"
                )));
            }
        }
        if ctx.principal.read_only && desc.kind == CapKind::Command {
            return Err(Error::forbidden("auth.token_read_only")
                .detail(format!("this API token can only read, `{id}` changes data")));
        }
        // `Tier::Admin` is enforced here, before policy: a policy can widen what members may do,
        // but never hand out admin-tier capabilities to non-admins.
        if desc.tier == Tier::Admin && !ctx.principal.is_tenant_admin() {
            return Err(Error::forbidden("authz.admin_required")
                .detail(format!("`{id}` is for workspace admins")));
        }
        if desc.tenant_scoped && ctx.principal.tenant_id.is_none() {
            return Err(Error::bad_request("tenant.required")
                .detail("this capability needs an active workspace"));
        }
        Ok(())
    }

    pub fn capability(&self, id: &str) -> Option<&CapabilityDescriptor> {
        self.inner.caps.get(id).map(|(d, _)| d)
    }

    /// Every capability visible on a door (sorted by id). Doors render their surface from this.
    pub fn capabilities(&self, door: Door) -> Vec<&CapabilityDescriptor> {
        self.inner
            .caps
            .values()
            .map(|(d, _)| d)
            .filter(|d| d.exposed_on(door))
            .collect()
    }

    pub fn manifests(&self) -> &[Manifest] {
        &self.inner.manifests
    }

    /// Publish an event to all subscribers (handlers run on spawned tasks; live listeners such
    /// as SSE use [`Kernel::subscribe`]).
    pub fn emit(&self, ctx: &Ctx, event: Event) {
        let ctx = ctx.internal();
        // inside `hold_events` the event waits for the commit
        if let Err((ctx, event)) = events::hold(ctx, event) {
            self.inner.bus.emit(ctx, event);
        }
    }

    /// Run `work` and deliver the events it emits (on this task) only when it returns `Ok`; on
    /// `Err` they are dropped. Used by units of work: nobody hears about a change that rolled back
    /// or has not committed yet.
    pub async fn hold_events<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        if events::holding() {
            return work.await;
        }
        let (out, held) = events::collect(work).await;
        if out.is_ok() {
            for (ctx, event) in held {
                self.inner.bus.emit(ctx, event);
            }
        }
        out
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.inner.bus.subscribe()
    }

    pub fn extensions(&self) -> &ExtensionRegistry {
        &self.inner.extensions
    }

    pub fn resource<T: Send + Sync + 'static>(&self) -> Result<Arc<T>> {
        self.inner.resources.get::<T>().ok_or_else(|| {
            Error::internal().detail(format!("missing resource {}", std::any::type_name::<T>()))
        })
    }

    /// Ids of all registered capabilities grouped by owner (for `sotun doctor` and docs).
    pub fn registry_snapshot(&self) -> HashMap<String, Vec<String>> {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for (d, _) in self.inner.caps.values() {
            m.entry(d.owner.clone()).or_default().push(d.id.clone());
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sotun_types::Principal;
    use uuid::Uuid;

    struct Caps;
    impl Plugin for Caps {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "t".into(),
                version: "0".into(),
                title: "test".into(),
                depends_on: vec![],
            }
        }
        fn build(&self, r: &mut Registrar) -> Result<()> {
            for (id, tier, tenant_scoped) in [
                ("t.thing.purge", Tier::Admin, true),
                ("t.thing.list", Tier::Read, true),
                ("t.global.list", Tier::Read, false),
            ] {
                r.capability(
                    CapabilityDescriptor {
                        id: id.into(),
                        kind: CapKind::Query,
                        tier,
                        title: id.into(),
                        description: String::new(),
                        input_schema: Value::Null,
                        output_schema: Value::Null,
                        expose: vec![Door::Http],
                        idempotent: true,
                        tenant_scoped,
                        owner: String::new(),
                    },
                    handler(|_, v| async move { Ok(v) }),
                );
            }
            Ok(())
        }
    }

    fn kernel() -> Kernel {
        Kernel::builder()
            .plugin(Caps)
            .authorizer(AllowAll)
            .build()
            .unwrap()
    }

    fn member(tenant: Option<Uuid>) -> Principal {
        Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: tenant,
            roles: vec!["member".into()],
            ..Default::default()
        }
    }

    fn code(r: Result<()>) -> String {
        r.err().map(|e| e.code.to_string()).unwrap_or_default()
    }

    /// `check_access` answers exactly as `execute` would before the handler (SEC-2 / SEC-5b).
    #[test]
    fn check_access_applies_the_same_gates_as_execute() {
        let k = kernel();
        let t = Some(Uuid::new_v4());
        let ctx = |p: Principal| Ctx::new(&k, p, Door::Http);

        // admin tier needs a workspace admin, whatever the authorizer says
        assert_eq!(
            code(k.check_access(&ctx(member(t)), "t.thing.purge")),
            "authz.admin_required"
        );
        let mut admin = member(t);
        admin.roles = vec!["admin".into()];
        assert!(k.check_access(&ctx(admin), "t.thing.purge").is_ok());

        // a tenant-scoped capability needs an active workspace
        assert_eq!(
            code(k.check_access(&ctx(member(None)), "t.thing.list")),
            "tenant.required"
        );

        // a pinned token stays in its workspace and off global capabilities
        let mut pinned = member(t);
        pinned.pinned_tenant = Some(Uuid::new_v4());
        assert_eq!(
            code(k.check_access(&ctx(pinned.clone()), "t.thing.list")),
            "auth.token_pinned"
        );
        pinned.pinned_tenant = t;
        assert!(k.check_access(&ctx(pinned.clone()), "t.thing.list").is_ok());
        assert_eq!(
            code(k.check_access(&ctx(pinned), "t.global.list")),
            "auth.token_pinned"
        );
    }
}
