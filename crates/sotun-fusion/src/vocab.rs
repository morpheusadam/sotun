//! Domain vocabulary (docs/fusion/VOCAB.md): concepts with English and Persian synonyms, and the
//! mapper that turns the entities of a capability map into concepts with a confidence score.
//!
//! Packs are JSON files, one per domain. The seed packs ship inside the crate; a live copy is kept
//! next to `fusion.db` and grows when a proposal is approved.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sotun_types::{Error, Result};

use crate::map::{CapabilityMap, Entity};

const SEED: [(&str, &str); 3] = [
    ("accounting", include_str!("../packs/accounting.json")),
    ("gold", include_str!("../packs/gold.json")),
    ("trading", include_str!("../packs/trading.json")),
];

/// At or above this confidence an entity counts as mapped; below it, it becomes a proposal.
pub const MAPPED_AT: f64 = 0.75;
/// Below this the nearest concept is not even suggested.
const SUGGEST_AT: f64 = 0.4;
/// An alias is a little weaker than the concept name itself.
const ALIAS_WEIGHT: f64 = 0.95;
const FIELD_BONUS: f64 = 0.15;
const RELATION_BONUS: f64 = 0.1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Aliases {
    #[serde(default)]
    pub en: Vec<String>,
    #[serde(default)]
    pub fa: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Concept {
    pub name: String,
    #[serde(default)]
    pub definition: String,
    #[serde(default)]
    pub aliases: Aliases,
    /// Typical field names; a repository entity that has them is more likely this concept.
    #[serde(default)]
    pub fields: Vec<String>,
    /// Concepts this one is usually related to.
    #[serde(default)]
    pub related: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pack {
    pub domain: String,
    pub version: u32,
    pub concepts: Vec<Concept>,
}

#[derive(Debug, Clone)]
pub struct Vocab {
    pub packs: Vec<Pack>,
    dir: Option<PathBuf>,
}

fn pack_error(what: &str, e: &dyn std::fmt::Display) -> Error {
    tracing::error!(error = %e, "{what}");
    Error::internal().detail(what.to_string())
}

impl Vocab {
    /// The seed packs only; nothing is written anywhere.
    #[must_use]
    pub fn embedded() -> Self {
        let packs = SEED
            .iter()
            .filter_map(|(_, body)| serde_json::from_str(body).ok())
            .collect();
        Self { packs, dir: None }
    }

    /// Load the live packs from `dir`. A seed pack that is missing there is copied in first, so a
    /// fresh machine starts with the seeds and keeps what it learns.
    pub fn load(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)
            .map_err(|e| pack_error("cannot create the vocabulary packs folder", &e))?;
        for (domain, body) in SEED {
            let file = dir.join(format!("{domain}.json"));
            if !file.exists() {
                std::fs::write(&file, body)
                    .map_err(|e| pack_error("cannot seed a vocabulary pack", &e))?;
            }
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| pack_error("cannot read the vocabulary packs folder", &e))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        let mut packs = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| pack_error("cannot read a vocabulary pack", &e))?;
            let pack: Pack = serde_json::from_str(&text).map_err(|e| {
                Error::bad_request("fusion.bad_pack")
                    .detail(format!("{} does not parse: {e}", file.display()))
            })?;
            packs.push(pack);
        }
        Ok(Self {
            packs,
            dir: Some(dir.to_path_buf()),
        })
    }

    pub fn concept_count(&self) -> usize {
        self.packs.iter().map(|p| p.concepts.len()).sum()
    }

    fn find(&self, domain: Option<&str>, name: &str) -> Option<(usize, usize)> {
        for (pi, pack) in self.packs.iter().enumerate() {
            if domain.is_some_and(|d| d != pack.domain) {
                continue;
            }
            if let Some(ci) = pack
                .concepts
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(name))
            {
                return Some((pi, ci));
            }
        }
        None
    }

    /// Domain of the concept called `name`.
    pub fn domain_of(&self, domain: Option<&str>, name: &str) -> Option<(String, String)> {
        let (pi, ci) = self.find(domain, name)?;
        Some((
            self.packs[pi].domain.clone(),
            self.packs[pi].concepts[ci].name.clone(),
        ))
    }

    /// Teach the vocabulary that `term` means the concept; the pack file is rewritten.
    /// Returns false when the term was already known (nothing is written).
    pub fn add_alias(&mut self, domain: Option<&str>, concept: &str, term: &str) -> Result<bool> {
        let (pi, ci) = self.find(domain, concept).ok_or_else(|| {
            Error::not_found("fusion.concept_not_found").detail(format!("no concept {concept}"))
        })?;
        let wanted = tokens(term);
        let c = &mut self.packs[pi].concepts[ci];
        let known = std::iter::once(&c.name)
            .chain(&c.aliases.en)
            .chain(&c.aliases.fa)
            .any(|t| tokens(t) == wanted);
        if wanted.is_empty() || known {
            return Ok(false);
        }
        let list = if is_persian(term) {
            &mut c.aliases.fa
        } else {
            &mut c.aliases.en
        };
        list.push(wanted.join(" "));
        list.sort();
        self.save(pi)?;
        Ok(true)
    }

    /// Add a new concept to a domain pack (the domain pack is created when new).
    pub fn add_concept(&mut self, domain: &str, name: &str, definition: &str) -> Result<()> {
        if domain.is_empty()
            || !domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(Error::bad_request("fusion.bad_domain")
                .detail("a domain is letters, digits and dashes"));
        }
        if self.find(Some(domain), name).is_some() {
            return Ok(());
        }
        let pi = if let Some(pi) = self.packs.iter().position(|p| p.domain == domain) {
            pi
        } else {
            self.packs.push(Pack {
                domain: domain.to_string(),
                version: 1,
                concepts: Vec::new(),
            });
            self.packs.len() - 1
        };
        self.packs[pi].concepts.push(Concept {
            name: name.to_string(),
            definition: definition.to_string(),
            aliases: Aliases::default(),
            fields: Vec::new(),
            related: Vec::new(),
        });
        self.save(pi)
    }

    fn save(&self, pi: usize) -> Result<()> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        let pack = &self.packs[pi];
        let mut text = serde_json::to_string_pretty(pack)
            .map_err(|e| pack_error("cannot serialise a vocabulary pack", &e))?;
        text.push('\n');
        let file = dir.join(format!("{}.json", pack.domain));
        let tmp = dir.join(format!(".{}.json.tmp", pack.domain));
        std::fs::write(&tmp, text).map_err(|e| pack_error("cannot write a vocabulary pack", &e))?;
        std::fs::rename(&tmp, &file).map_err(|e| pack_error("cannot replace a vocabulary pack", &e))
    }
}

// ---------------------------------------------------------------------------------------------
// Matching

const NOISE: [&str; 13] = [
    "view", "abstract", "base", "model", "mixin", "csv", "table", "record", "manager", "form",
    "entity", "ها", "the",
];

fn is_persian(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

fn singular(w: &str) -> String {
    let n = w.chars().count();
    if n > 4 && w.ends_with("ies") {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if n > 4 && (w.ends_with("sses") || w.ends_with("xes") || w.ends_with("ches")) {
        return w[..w.len() - 2].to_string();
    }
    if n > 3 && w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        return w[..w.len() - 1].to_string();
    }
    w.to_string()
}

/// Lower-case word list of an identifier or phrase: camelCase, snake_case and spaced words,
/// plural endings and generic noise words (View, Abstract, Base...) removed, sorted and de-duplicated.
pub fn tokens(s: &str) -> Vec<String> {
    let s: String = s
        .chars()
        .map(|c| match c {
            '\u{064A}' => '\u{06CC}',
            '\u{0643}' => '\u{06A9}',
            c => c,
        })
        .collect();
    let chars: Vec<char> = s.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let boundary = i > 0
            && c.is_uppercase()
            && (chars[i - 1].is_lowercase()
                || (chars[i - 1].is_uppercase()
                    && chars.get(i + 1).is_some_and(|n| n.is_lowercase())));
        if boundary && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let set: BTreeSet<String> = words
        .into_iter()
        .map(|w| singular(&w))
        .filter(|w| !NOISE.contains(&w.as_str()))
        .collect();
    set.into_iter().collect()
}

fn trigrams(s: &str) -> BTreeSet<String> {
    let c: Vec<char> = s.chars().collect();
    c.windows(3).map(|w| w.iter().collect()).collect()
}

fn dice<T: Ord>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let both = a.intersection(b).count();
    #[allow(clippy::cast_precision_loss)]
    let r = 2.0 * both as f64 / (a.len() + b.len()) as f64;
    r
}

/// Similarity of two token lists in 0..=1; only identical lists reach 1.
fn similarity(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let sa: BTreeSet<&String> = a.iter().collect();
    let sb: BTreeSet<&String> = b.iter().collect();
    let by_word = dice(&sa, &sb);
    let ja = a.join("");
    let jb = b.join("");
    let by_text = if ja.chars().count() >= 4 && jb.chars().count() >= 4 {
        0.9 * dice(&trigrams(&ja), &trigrams(&jb))
    } else {
        0.0
    };
    by_word.max(by_text).min(0.89)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldMatch {
    pub field: String,
    pub concept_field: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Candidate {
    pub domain: String,
    pub concept: String,
    pub confidence: f64,
    /// The name or synonym that matched.
    pub via: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityMapping {
    pub entity: String,
    pub item_id: String,
    pub domain: String,
    pub concept: String,
    pub confidence: f64,
    pub via: String,
    pub fields: Vec<FieldMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Proposal {
    pub entity: String,
    pub item_id: String,
    /// The nearest concept when one is close enough to mention.
    pub suggested: Option<Candidate>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Outcome {
    pub mapped: Vec<EntityMapping>,
    pub proposals: Vec<Proposal>,
}

impl Outcome {
    /// Share of entities that are mapped, 0 when there are none.
    pub fn mapped_ratio(&self) -> f64 {
        let n = self.mapped.len() + self.proposals.len();
        if n == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let r = self.mapped.len() as f64 / n as f64;
        r
    }
}

struct Term {
    domain: usize,
    concept: usize,
    text: String,
    tokens: Vec<String>,
    weight: f64,
}

fn terms(vocab: &Vocab, only_domain: Option<&str>) -> Vec<Term> {
    let mut out = Vec::new();
    for (pi, pack) in vocab.packs.iter().enumerate() {
        if only_domain.is_some_and(|d| d != pack.domain) {
            continue;
        }
        for (ci, c) in pack.concepts.iter().enumerate() {
            out.push(Term {
                domain: pi,
                concept: ci,
                text: c.name.clone(),
                tokens: tokens(&c.name),
                weight: 1.0,
            });
            for a in c.aliases.en.iter().chain(&c.aliases.fa) {
                out.push(Term {
                    domain: pi,
                    concept: ci,
                    text: a.clone(),
                    tokens: tokens(a),
                    weight: ALIAS_WEIGHT,
                });
            }
        }
    }
    out
}

/// Share of the concept's typical fields (up to three) that the entity has, 0..=1.
fn field_overlap(e: &Entity, c: &Concept) -> f64 {
    if c.fields.is_empty() {
        return 0.0;
    }
    let have: BTreeSet<Vec<String>> = e.fields.iter().map(|f| tokens(&f.name)).collect();
    let hit = c
        .fields
        .iter()
        .filter(|h| have.contains(&tokens(h)))
        .count();
    #[allow(clippy::cast_precision_loss)]
    let r = (hit as f64 / c.fields.len().min(3) as f64).min(1.0);
    r
}

fn field_matches(e: &Entity, c: &Concept) -> Vec<FieldMatch> {
    let mut out = Vec::new();
    for f in &e.fields {
        let ft = tokens(&f.name);
        if let Some(h) = c.fields.iter().find(|h| tokens(h) == ft && !ft.is_empty()) {
            out.push(FieldMatch {
                field: f.name.clone(),
                concept_field: h.clone(),
            });
        }
    }
    out
}

/// Best concept per entity: name or synonym similarity, plus a bonus for typical fields.
fn best(vocab: &Vocab, terms: &[Term], e: &Entity) -> Option<(Candidate, usize, usize)> {
    let et = tokens(&e.name);
    let mut top: Option<(f64, f64, usize, usize, &str)> = None;
    for t in terms {
        let sim = similarity(&et, &t.tokens) * t.weight;
        if sim < SUGGEST_AT {
            continue;
        }
        let c = &vocab.packs[t.domain].concepts[t.concept];
        let conf = (sim + FIELD_BONUS * field_overlap(e, c)).min(1.0);
        if top.is_none_or(|(best_conf, ..)| conf > best_conf) {
            top = Some((conf, sim, t.domain, t.concept, &t.text));
        }
    }
    let (conf, _, d, c, via) = top?;
    Some((
        Candidate {
            domain: vocab.packs[d].domain.clone(),
            concept: vocab.packs[d].concepts[c].name.clone(),
            confidence: (conf * 100.0).round() / 100.0,
            via: via.to_string(),
        },
        d,
        c,
    ))
}

/// Map the entities of `map` onto the vocabulary. `domain` limits the packs that are used.
pub fn map_entities(vocab: &Vocab, map: &CapabilityMap, domain: Option<&str>) -> Outcome {
    let terms = terms(vocab, domain);
    let mut picks: Vec<Option<(Candidate, usize, usize)>> = map
        .entities
        .iter()
        .map(|e| best(vocab, &terms, e))
        .collect();

    // Second pass: a borderline entity that is related to an already mapped one gains a little.
    let mapped_names: Vec<Option<String>> = picks
        .iter()
        .map(|p| {
            p.as_ref()
                .filter(|(c, ..)| c.confidence >= MAPPED_AT)
                .map(|(c, ..)| c.concept.clone())
        })
        .collect();
    for (i, e) in map.entities.iter().enumerate() {
        let Some((cand, d, c)) = picks[i].as_mut() else {
            continue;
        };
        if cand.confidence >= MAPPED_AT {
            continue;
        }
        let related = &vocab.packs[*d].concepts[*c].related;
        let linked = map.relations.iter().any(|r| {
            let other = if r.from == e.name {
                &r.to
            } else if r.to == e.name {
                &r.from
            } else {
                return false;
            };
            map.entities
                .iter()
                .position(|x| &x.name == other)
                .and_then(|j| mapped_names[j].as_ref())
                .is_some_and(|m| related.iter().any(|x| x == m))
        });
        if linked {
            cand.confidence = ((cand.confidence + RELATION_BONUS) * 100.0).round() / 100.0;
        }
    }

    let mut out = Outcome::default();
    for (e, pick) in map.entities.iter().zip(picks) {
        match pick {
            Some((cand, d, c)) if cand.confidence >= MAPPED_AT => {
                out.mapped.push(EntityMapping {
                    entity: e.name.clone(),
                    item_id: e.id.clone(),
                    domain: cand.domain,
                    concept: cand.concept,
                    confidence: cand.confidence,
                    via: cand.via,
                    fields: field_matches(e, &vocab.packs[d].concepts[c]),
                });
            }
            other => out.proposals.push(Proposal {
                entity: e.name.clone(),
                item_id: e.id.clone(),
                suggested: other.map(|(c, ..)| c),
            }),
        }
    }
    out
}

/// One line per concept for `sotun fusion vocab list`.
pub fn summary(vocab: &Vocab) -> Value {
    let packs: Vec<Value> = vocab
        .packs
        .iter()
        .map(|p| {
            let aliases: usize = p
                .concepts
                .iter()
                .map(|c| c.aliases.en.len() + c.aliases.fa.len())
                .sum();
            json!({
                "domain": p.domain,
                "concepts": p.concepts.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
                "aliases": aliases,
            })
        })
        .collect();
    json!({ "packs": packs })
}
