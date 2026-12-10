//! The capability map: one JSON document per repository revision.
//! Schema: `schemas/fusion-capability-map.schema.json`; the two change together.

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityMap {
    pub schema_version: u32,
    pub repo: Repo,
    pub entities: Vec<Entity>,
    pub relations: Vec<Relation>,
    pub endpoints: Vec<Endpoint>,
    pub functions: Vec<Function>,
    pub commands: Vec<Command>,
    pub config: Vec<ConfigKey>,
    pub screens: Vec<Screen>,
    pub dependencies: Vec<Dependency>,
}

impl CapabilityMap {
    /// An empty map of the repository `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            repo: Repo {
                name: name.into(),
                ..Repo::default()
            },
            entities: Vec::new(),
            relations: Vec::new(),
            endpoints: Vec::new(),
            functions: Vec::new(),
            commands: Vec::new(),
            config: Vec::new(),
            screens: Vec::new(),
            dependencies: Vec::new(),
        }
    }

    /// Drop the value of every secret config key: secrets are never stored.
    pub fn redact(&mut self) {
        for key in self.config.iter_mut().filter(|k| k.secret) {
            key.default = None;
        }
    }
}

/// Stable item id: `kind:path:qualified_name`.
pub fn item_id(kind: &str, file: &str, qualified_name: &str) -> String {
    format!("{kind}:{file}:{qualified_name}")
}

/// Only `permissive` code may feed generation; the rest is analysed and run externally.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenceClass {
    Permissive,
    Copyleft,
    #[default]
    Unknown,
}

impl LicenceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permissive => "permissive",
            Self::Copyleft => "copyleft",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repo {
    pub name: String,
    pub url: Option<String>,
    pub revision: Option<String>,
    pub licence: Option<String>,
    pub licence_class: LicenceClass,
    pub languages: Vec<String>,
    pub stack: Vec<String>,
}

/// Where an item was found; `line` starts at 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub id: String,
    pub source: Source,
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    /// Normalised type, when known.
    #[serde(rename = "type")]
    pub ty: Option<String>,
    /// The type as the repository writes it.
    pub source_type: String,
    pub required: bool,
    pub unique: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    ManyToOne,
    OneToOne,
    ManyToMany,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub id: String,
    pub source: Source,
    pub from: String,
    pub to: String,
    pub kind: RelationKind,
    pub field: String,
}

/// A parameter of an endpoint or an argument of a command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arg {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Option<String>,
    pub required: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub id: String,
    pub source: Source,
    pub method: String,
    pub path: String,
    pub handler: Option<String>,
    pub params: Vec<Arg>,
    pub auth: Option<String>,
    pub entity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub id: String,
    pub source: Source,
    pub name: String,
    pub signature: String,
    pub doc: Option<String>,
    /// Names of the entities it works on.
    pub entities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub id: String,
    pub source: Source,
    pub name: String,
    pub args: Vec<Arg>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigKey {
    pub id: String,
    pub source: Source,
    pub key: String,
    /// Always `None` for a secret key.
    pub default: Option<String>,
    pub secret: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenKind {
    List,
    Form,
    Detail,
    Dashboard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub id: String,
    pub source: Source,
    pub name: String,
    pub route: Option<String>,
    pub kind: ScreenKind,
    pub entity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub id: String,
    pub source: Source,
    pub name: String,
    pub version: Option<String>,
    /// Package index: `pypi`, `npm`, `packagist`, `cargo`...
    pub ecosystem: String,
}
