//! # sotun-authz
//!
//! Capability-level authorization. A [`PolicySet`] is loaded from YAML (one file per app,
//! `apps/<app>/policies.yaml`, merged) and installed into the kernel with
//! `Kernel::builder().authorizer(policy_set)`.
//!
//! Evaluation for `(principal, capability, door)`:
//! 1. platform operator -> allow;
//! 2. any matching `forbid` rule -> deny (`authz.forbidden`), forbid always wins;
//! 3. tenant `owner`/`admin` -> allow;
//! 4. any matching `permit` rule -> allow;
//! 5. otherwise deny (`authz.denied`). Default deny.
//!
//! A rule matches when one of its `roles` is held (`"*"` = any signed-in user, `"anyone"` =
//! also anonymous), one of its `capabilities` patterns matches the id (`crm.lead.*`,
//! `crm.*.read`, `*`), and (if given) the door is in `doors`.
//!
//! `when` (row conditions such as `{ owner: true }`) and `fields` (field masks) are carried
//! for the record engine (M2/M3: `sotun-engine` applies them as SQL filters / projections);
//! this crate only decides capability access.
//!
//! ```yaml
//! permit:
//!   - roles: [crm.sales]
//!     capabilities: [crm.lead.*, crm.contact.read, crm.contact.list]
//!   - roles: [member]
//!     capabilities: ["*.read", "*.list"]
//! forbid:
//!   - roles: [crm.intern]
//!     capabilities: [crm.lead.delete]
//!     doors: [mcp, ai]
//! ```

use serde::{Deserialize, Serialize};
use sotun_kernel::{Authorizer, CapabilityDescriptor, Ctx};
use sotun_types::{Door, Error, FieldError, Principal, Result};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub roles: Vec<String>,
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub doors: Vec<Door>,
    /// Row condition for the record engine; checked at load (`policy.invalid_when`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<serde_json::Value>,
    /// Field allow-list / mask for the record engine; checked at load (`policy.invalid_fields`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicySet {
    #[serde(default)]
    pub permit: Vec<Rule>,
    #[serde(default)]
    pub forbid: Vec<Rule>,
}

impl PolicySet {
    /// Built-in platform rules: everybody may call `sotun.system.*` queries; signed-in users
    /// may read their own platform data (`sotun.me.*`).
    pub fn platform_defaults() -> Self {
        PolicySet {
            permit: vec![
                Rule {
                    roles: vec!["anyone".into()],
                    capabilities: vec!["sotun.system.*".into()],
                    ..Default::default()
                },
                Rule {
                    roles: vec!["*".into()],
                    capabilities: vec!["sotun.me.*".into()],
                    ..Default::default()
                },
                // Sync pull/push/conflicts: what a caller may read or write is still decided by
                // the model capabilities the sync engine calls on their behalf.
                Rule {
                    roles: vec!["*".into()],
                    capabilities: vec!["sotun.sync.*".into()],
                    ..Default::default()
                },
                // Reading what apps and models exist is how an agent learns the instance; the
                // authoring capabilities (`sotun.app.draft|apply|source`) stay admin-only.
                Rule {
                    roles: vec!["*".into()],
                    capabilities: vec![
                        "sotun.app.list".into(),
                        "sotun.app.describe".into(),
                        "sotun.model.*".into(),
                    ],
                    ..Default::default()
                },
                // Who else is here, and the caller's own signed-in devices (the handler insists
                // on a login session). Changing members is `Tier::Admin`, so no rule here.
                Rule {
                    roles: vec!["*".into()],
                    capabilities: vec!["sotun.member.list".into(), "sotun.device.*".into()],
                    ..Default::default()
                },
                // Background jobs: everyone reads and cancels their workspace's jobs; only a
                // member holding `sotun.runner` (an API token on a runner machine) claims work.
                Rule {
                    roles: vec!["*".into()],
                    capabilities: vec![
                        "sotun.job.list".into(),
                        "sotun.job.get".into(),
                        "sotun.job.cancel".into(),
                    ],
                    ..Default::default()
                },
                Rule {
                    roles: vec!["sotun.runner".into()],
                    capabilities: vec![
                        "sotun.job.claim".into(),
                        "sotun.job.heartbeat".into(),
                        "sotun.job.complete".into(),
                        "sotun.job.fail".into(),
                    ],
                    ..Default::default()
                },
            ],
            forbid: vec![],
        }
    }

    /// Parse one YAML policy file; errors carry `/permit/0/roles`-style paths.
    pub fn from_yaml(src: &str, file: &str) -> Result<Self> {
        let set: PolicySet = serde_yaml::from_str(src).map_err(|e| {
            Error::validation(vec![
                FieldError::new(file, "policy.parse", e.to_string())
                    .hint("see docs/definition-reference.md#policies"),
            ])
        })?;
        set.validate(file)?;
        Ok(set)
    }

    pub fn validate(&self, file: &str) -> Result<()> {
        let mut errs = vec![];
        for (kind, rules) in [("permit", &self.permit), ("forbid", &self.forbid)] {
            for (i, r) in rules.iter().enumerate() {
                if r.roles.is_empty() {
                    errs.push(FieldError::new(
                        format!("{file}/{kind}/{i}/roles"),
                        "policy.roles_empty",
                        "at least one role",
                    ));
                }
                if r.capabilities.is_empty() {
                    errs.push(FieldError::new(
                        format!("{file}/{kind}/{i}/capabilities"),
                        "policy.capabilities_empty",
                        "at least one capability pattern",
                    ));
                }
                if let Some(f) = &r.fields
                    && let Err(why) = check_fields(f)
                {
                    errs.push(
                        FieldError::new(
                            format!("{file}/{kind}/{i}/fields"),
                            "policy.invalid_fields",
                            why,
                        )
                        .hint(
                            "`fields` is null, a list of field names, or an object with only `allow`, `deny`, `read`, `write`, each a list of field names",
                        ),
                    );
                }
                if let Some(w) = &r.when
                    && let Err(why) = check_when(w)
                {
                    errs.push(
                        FieldError::new(
                            format!("{file}/{kind}/{i}/when"),
                            "policy.invalid_when",
                            why,
                        )
                        .hint("`when` is a filter object such as `{ owner: true }` or `{ status: { eq: open } }`"),
                    );
                }
                for (j, c) in r.capabilities.iter().enumerate() {
                    if !c
                        .split('.')
                        .all(|s| s == "*" || sotun_types::is_valid_key(s))
                    {
                        errs.push(
                            FieldError::new(
                                format!("{file}/{kind}/{i}/capabilities/{j}"),
                                "policy.bad_pattern",
                                format!("`{c}` is not a capability pattern"),
                            )
                            .hint("dot-separated snake_case segments or `*`, e.g. `crm.lead.*`"),
                        );
                    }
                }
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(errs))
        }
    }

    pub fn merge(mut self, other: PolicySet) -> Self {
        self.permit.extend(other.permit);
        self.forbid.extend(other.forbid);
        self
    }

    /// The decision, without the kernel (used by the CLI `sotun policy check` and by tests).
    pub fn decide(&self, p: &Principal, capability: &str, door: Door) -> Result<()> {
        if p.operator {
            return Ok(());
        }
        if self.forbid.iter().any(|r| matches(r, p, capability, door)) {
            return Err(Error::forbidden("authz.forbidden")
                .detail(format!("`{capability}` is forbidden for your role")));
        }
        if p.tenant_id.is_some() && p.is_tenant_admin() {
            return Ok(());
        }
        if self.permit.iter().any(|r| matches(r, p, capability, door)) {
            return Ok(());
        }
        if p.user_id.is_none() {
            return Err(Error::unauthorized());
        }
        Err(Error::forbidden("authz.denied").detail(format!("no policy permits `{capability}`")))
    }

    /// Rules that permit this capability for this principal: the record engine reads their
    /// `when` / `fields` to build row filters and field masks.
    pub fn matching_permits<'a>(
        &'a self,
        p: &'a Principal,
        capability: &'a str,
        door: Door,
    ) -> impl Iterator<Item = &'a Rule> + 'a {
        self.permit
            .iter()
            .filter(move |r| matches(r, p, capability, door))
    }
}

fn is_name_list(v: &serde_json::Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.iter().all(|x| x.is_string()))
}

/// SEC-4: a `fields` value the engine would not understand must fail at load, not open the rule.
fn check_fields(v: &serde_json::Value) -> std::result::Result<(), String> {
    use serde_json::Value;
    match v {
        Value::Null => Ok(()),
        Value::Array(_) if is_name_list(v) => Ok(()),
        Value::Array(_) => Err("every entry of a `fields` list must be a field name".into()),
        Value::Object(o) => {
            if o.is_empty() {
                return Err(
                    "an empty `fields` object; give `allow`, `deny`, `read` or `write`".into(),
                );
            }
            for (k, x) in o {
                if !matches!(k.as_str(), "allow" | "deny" | "read" | "write") {
                    return Err(format!(
                        "unknown key `{k}` in `fields` (allowed: allow, deny, read, write)"
                    ));
                }
                if !is_name_list(x) {
                    return Err(format!("`fields.{k}` must be a list of field names"));
                }
            }
            Ok(())
        }
        _ => Err("`fields` must be null, a list of field names or an object".into()),
    }
}

/// SEC-4: `when` must be a filter object the engine can parse (`{ owner: true }` is the
/// shorthand for the caller's own rows).
fn check_when(v: &serde_json::Value) -> std::result::Result<(), String> {
    if !v.is_object() {
        return Err("`when` must be a filter object".into());
    }
    sotun_model::Filter::from_value(v).map(|_| ())
}

fn matches(r: &Rule, p: &Principal, capability: &str, door: Door) -> bool {
    let role_ok = r.roles.iter().any(|role| match role.as_str() {
        "anyone" => true,
        "*" => p.user_id.is_some(),
        other => p.has_role(other),
    });
    role_ok
        && (r.doors.is_empty() || r.doors.contains(&door))
        && r.capabilities
            .iter()
            .any(|pat| pattern_match(pat, capability))
}

/// Segment-wise match; `*` matches one segment, a trailing `*` matches the rest.
/// Allocation-free: walks both strings segment by segment (O(segments), no Vec).
pub fn pattern_match(pattern: &str, id: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let mut pat = pattern.split('.');
    let mut seg = id.split('.');
    loop {
        match (pat.next(), seg.next()) {
            (None, None) => return true,
            (Some("*"), Some(_)) => {
                // a trailing `*` matches the rest
                let mut rest = pat.clone();
                if rest.next().is_none() {
                    return true;
                }
            }
            (Some(p), Some(s)) if p == s => {}
            _ => return false,
        }
    }
}

impl Authorizer for PolicySet {
    fn authorize(&self, ctx: &Ctx, cap: &CapabilityDescriptor) -> Result<()> {
        self.decide(&ctx.principal, &cap.id, ctx.door)
    }
}
