//! What changed between two sets of app definitions, in terms a developer recognises: which
//! model, view, workflow, report, notification or job of which app was added, removed or changed.
//! `AppDef` is `Serialize` but not `PartialEq`, so definitions are compared as JSON values.

use serde::Serialize;
use serde_json::Value;
use sotun_model::AppDef;

/// Keyed sections of an app definition (each is a map of key to definition).
pub const SECTIONS: [&str; 6] = [
    "models",
    "views",
    "workflows",
    "reports",
    "notifications",
    "jobs",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Removed,
    Changed,
}

/// One difference. `section` is a keyed section or `app` (version, title, dependencies); then
/// `key` is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub app: String,
    pub section: String,
    pub key: String,
    pub kind: Kind,
}

impl Change {
    fn new(app: &str, section: &str, key: &str, kind: Kind) -> Self {
        Self {
            app: app.into(),
            section: section.into(),
            key: key.into(),
            kind,
        }
    }

    /// `crm: model `lead` changed`.
    pub fn describe(&self) -> String {
        let what = match self.kind {
            Kind::Added => "added",
            Kind::Removed => "removed",
            Kind::Changed => "changed",
        };
        if self.section == "app" {
            return format!("{}: app settings {what}", self.app);
        }
        let noun = self.section.strip_suffix('s').unwrap_or(&self.section);
        format!("{}: {noun} `{}` {what}", self.app, self.key)
    }
}

fn json(app: &AppDef) -> Value {
    serde_json::to_value(app).unwrap_or(Value::Null)
}

fn section<'a>(v: &'a Value, name: &str) -> Option<&'a serde_json::Map<String, Value>> {
    v.get(name).and_then(Value::as_object)
}

/// The app-level fields without the keyed sections.
fn rest(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        for s in SECTIONS {
            o.remove(s);
        }
    }
    v
}

fn diff_app(old: &Value, new: &Value, app: &str, out: &mut Vec<Change>) {
    if rest(old) != rest(new) {
        out.push(Change::new(app, "app", "", Kind::Changed));
    }
    for s in SECTIONS {
        let (a, b) = (section(old, s), section(new, s));
        let empty = serde_json::Map::new();
        let (a, b) = (a.unwrap_or(&empty), b.unwrap_or(&empty));
        for (k, v) in b {
            match a.get(k) {
                None => out.push(Change::new(app, s, k, Kind::Added)),
                Some(o) if o != v => out.push(Change::new(app, s, k, Kind::Changed)),
                Some(_) => {}
            }
        }
        for k in a.keys() {
            if !b.contains_key(k) {
                out.push(Change::new(app, s, k, Kind::Removed));
            }
        }
    }
}

/// Differences from `old` to `new`, ordered by app, then section, then key. A whole app that
/// appears or disappears is one `app` change of kind added or removed.
pub fn diff(old: &[AppDef], new: &[AppDef]) -> Vec<Change> {
    let mut out = vec![];
    let find = |list: &'_ [AppDef], name: &str| list.iter().position(|a| a.app == name);
    let mut names: Vec<&str> = old
        .iter()
        .chain(new.iter())
        .map(|a| a.app.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        match (find(old, name), find(new, name)) {
            (None, Some(_)) => out.push(Change::new(name, "app", "", Kind::Added)),
            (Some(_), None) => out.push(Change::new(name, "app", "", Kind::Removed)),
            (Some(i), Some(j)) => diff_app(&json(&old[i]), &json(&new[j]), name, &mut out),
            (None, None) => {}
        }
    }
    out
}

/// One line for the terminal: the first few descriptions, then a count.
pub fn summary(changes: &[Change]) -> String {
    const SHOWN: usize = 6;
    if changes.is_empty() {
        return "policies or files changed".into();
    }
    let mut parts: Vec<String> = changes.iter().take(SHOWN).map(Change::describe).collect();
    if changes.len() > SHOWN {
        parts.push(format!("and {} more", changes.len() - SHOWN));
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(yaml: &str) -> AppDef {
        serde_yaml::from_str(yaml).expect("app yaml")
    }

    const BASE: &str = "app: crm\nversion: '1'\ntitle: CRM\nmodels:\n  lead:\n    title: Lead\n    fields:\n      name: { type: string }\n";

    #[test]
    fn identical_definitions_have_no_changes() {
        assert!(diff(&[app(BASE)], &[app(BASE)]).is_empty());
    }

    #[test]
    fn whole_app_added_and_removed() {
        let a = diff(&[], &[app(BASE)]);
        assert_eq!(a, vec![Change::new("crm", "app", "", Kind::Added)]);
        let r = diff(&[app(BASE)], &[]);
        assert_eq!(r, vec![Change::new("crm", "app", "", Kind::Removed)]);
    }

    #[test]
    fn changed_added_removed_models() {
        let changed = BASE.replace("{ type: string }", "{ type: string, required: true }");
        let d = diff(&[app(BASE)], &[app(&changed)]);
        assert_eq!(d, vec![Change::new("crm", "models", "lead", Kind::Changed)]);

        let more = format!(
            "{BASE}  deal:\n    title: Deal\n    fields:\n      name: {{ type: string }}\n"
        );
        let d = diff(&[app(BASE)], &[app(&more)]);
        assert_eq!(d, vec![Change::new("crm", "models", "deal", Kind::Added)]);
        let d = diff(&[app(&more)], &[app(BASE)]);
        assert_eq!(d, vec![Change::new("crm", "models", "deal", Kind::Removed)]);
    }

    #[test]
    fn version_change_is_an_app_change() {
        let v2 = BASE.replace("version: '1'", "version: '2'");
        let d = diff(&[app(BASE)], &[app(&v2)]);
        assert_eq!(d, vec![Change::new("crm", "app", "", Kind::Changed)]);
    }

    #[test]
    fn describe_and_summary() {
        let c = Change::new("crm", "models", "lead", Kind::Changed);
        assert_eq!(c.describe(), "crm: model `lead` changed");
        assert_eq!(
            Change::new("crm", "app", "", Kind::Added).describe(),
            "crm: app settings added"
        );
        let many: Vec<Change> = (0..9)
            .map(|i| Change::new("crm", "views", &format!("v{i}"), Kind::Added))
            .collect();
        let s = summary(&many);
        assert!(
            s.contains("view `v0` added") && s.ends_with("and 3 more"),
            "{s}"
        );
        assert_eq!(summary(&[]), "policies or files changed");
    }
}
