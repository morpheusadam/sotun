//! `fusion.db`: one SQLite file for all projects, since learning must cross projects.
//! It holds no tenant data.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};
use sotun_types::{Error, Result};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use crate::map::CapabilityMap;

/// Each entry upgrades the file by one `user_version`. Never edit an entry that has shipped.
const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE repo (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  url TEXT,
  path TEXT NOT NULL UNIQUE,
  licence TEXT,
  licence_class TEXT NOT NULL CHECK (licence_class IN ('permissive','copyleft','unknown'))
);
CREATE TABLE map (
  id INTEGER PRIMARY KEY,
  repo_id INTEGER NOT NULL REFERENCES repo(id),
  revision TEXT,
  hash TEXT NOT NULL,
  document TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE (repo_id, hash)
);
CREATE TABLE concept (
  id INTEGER PRIMARY KEY,
  domain TEXT NOT NULL,
  name TEXT NOT NULL,
  definition TEXT,
  UNIQUE (domain, name)
);
CREATE TABLE alias (
  concept_id INTEGER NOT NULL REFERENCES concept(id),
  term TEXT NOT NULL,
  language TEXT NOT NULL DEFAULT '',
  stack TEXT NOT NULL DEFAULT '',
  weight REAL NOT NULL DEFAULT 1.0,
  PRIMARY KEY (concept_id, term, language, stack)
);
CREATE TABLE mapping (
  map_id INTEGER NOT NULL REFERENCES map(id),
  item_id TEXT NOT NULL,
  concept_id INTEGER NOT NULL REFERENCES concept(id),
  confidence REAL NOT NULL,
  status TEXT NOT NULL DEFAULT 'proposed' CHECK (status IN ('proposed','approved','rejected')),
  PRIMARY KEY (map_id, item_id, concept_id)
);
CREATE TABLE recipe (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  version INTEGER NOT NULL,
  stack TEXT NOT NULL,
  body TEXT NOT NULL,
  uses INTEGER NOT NULL DEFAULT 0,
  failures INTEGER NOT NULL DEFAULT 0,
  UNIQUE (name, version)
);
CREATE TABLE run (
  id INTEGER PRIMARY KEY,
  repo_id INTEGER NOT NULL REFERENCES repo(id),
  started_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  finished_at TEXT,
  outcome TEXT
);
CREATE TABLE metric (
  run_id INTEGER NOT NULL REFERENCES run(id),
  stage TEXT NOT NULL,
  millis INTEGER NOT NULL,
  note TEXT
);
",
    // 2: entities the vocabulary could not place yet (F5); approving one teaches the vocabulary.
    "
CREATE TABLE proposal (
  id INTEGER PRIMARY KEY,
  map_id INTEGER NOT NULL REFERENCES map(id),
  item_id TEXT NOT NULL,
  name TEXT NOT NULL,
  suggested_concept_id INTEGER REFERENCES concept(id),
  confidence REAL NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'proposed' CHECK (status IN ('proposed','approved','rejected')),
  UNIQUE (map_id, item_id)
);
",
];

const TABLES: [&str; 9] = [
    "repo", "map", "concept", "alias", "mapping", "recipe", "run", "metric", "proposal",
];

#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMap {
    pub id: i64,
    /// SHA-256 of the stored document, hex.
    pub hash: String,
    /// False when this repository already had the identical map.
    pub created: bool,
}

impl Store {
    /// Open the file, creating it and its folder when missing, and apply pending migrations.
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| {
                tracing::error!(error = %e, "cannot create the fusion database folder");
                Error::internal().detail("cannot create the folder of fusion.db")
            })?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await?;
        let store = Self { pool };
        store.migrate().await?;
        Ok(store)
    }

    async fn migrate(&self) -> Result<()> {
        // IMMEDIATE takes the write lock first, so two processes can not apply the same step.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *tx)
            .await?;
        let done = usize::try_from(version).unwrap_or(0);
        if done > MIGRATIONS.len() {
            return Err(Error::conflict("fusion.db_too_new")
                .detail("fusion.db was written by a newer sotun; upgrade this one"));
        }
        for step in &MIGRATIONS[done..] {
            sqlx::raw_sql(*step).execute(&mut *tx).await?;
        }
        let set = format!("PRAGMA user_version = {}", MIGRATIONS.len());
        sqlx::raw_sql(sqlx::AssertSqlSafe(set))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Row count of every table.
    pub async fn counts(&self) -> Result<BTreeMap<&'static str, i64>> {
        let mut out = BTreeMap::new();
        for table in TABLES {
            let sql = format!("SELECT count(*) FROM {table}");
            let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&self.pool)
                .await?;
            out.insert(table, n);
        }
        Ok(out)
    }

    /// Insert or refresh the repository at `path`; returns its id.
    pub async fn upsert_repo(&self, repo: &crate::map::Repo, path: &Path) -> Result<i64> {
        let id = sqlx::query_scalar(
            "INSERT INTO repo (name, url, path, licence, licence_class) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (path) DO UPDATE SET name = excluded.name, url = excluded.url,
               licence = excluded.licence, licence_class = excluded.licence_class
             RETURNING id",
        )
        .bind(&repo.name)
        .bind(&repo.url)
        .bind(path.to_string_lossy().into_owned())
        .bind(&repo.licence)
        .bind(repo.licence_class.as_str())
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Id of the repo at `path`; a new row is created when it was never seen (nothing else changes).
    pub async fn ensure_repo(&self, name: &str, path: &Path) -> Result<i64> {
        let id = sqlx::query_scalar(
            "INSERT INTO repo (name, path, licence_class) VALUES (?, ?, 'unknown')
             ON CONFLICT (path) DO UPDATE SET path = excluded.path RETURNING id",
        )
        .bind(name)
        .bind(path.to_string_lossy().into_owned())
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Store a map. Secret config values are dropped first; an identical map is not stored twice.
    pub async fn save_map(&self, repo_id: i64, map: &CapabilityMap) -> Result<SavedMap> {
        let mut map = map.clone();
        map.redact();
        let document = serde_json::to_string(&map).map_err(|e| {
            tracing::error!(error = %e, "cannot serialise the capability map");
            Error::internal()
        })?;
        let hash: String = Sha256::digest(document.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let inserted = sqlx::query(
            "INSERT INTO map (repo_id, revision, hash, document) VALUES (?, ?, ?, ?)
             ON CONFLICT (repo_id, hash) DO NOTHING",
        )
        .bind(repo_id)
        .bind(&map.repo.revision)
        .bind(&hash)
        .bind(&document)
        .execute(&self.pool)
        .await?
        .rows_affected();
        let id = sqlx::query_scalar("SELECT id FROM map WHERE repo_id = ? AND hash = ?")
            .bind(repo_id)
            .bind(&hash)
            .fetch_one(&self.pool)
            .await?;
        Ok(SavedMap {
            id,
            hash,
            created: inserted == 1,
        })
    }

    pub async fn load_map(&self, id: i64) -> Result<CapabilityMap> {
        let document: Option<String> = sqlx::query_scalar("SELECT document FROM map WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let document = document.ok_or_else(|| Error::not_found("fusion.map_not_found"))?;
        serde_json::from_str(&document).map_err(|e| {
            tracing::error!(error = %e, map = id, "stored capability map does not parse");
            Error::internal().detail("a stored capability map does not parse")
        })
    }

    pub async fn start_run(&self, repo_id: i64) -> Result<i64> {
        let id = sqlx::query_scalar("INSERT INTO run (repo_id) VALUES (?) RETURNING id")
            .bind(repo_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(id)
    }

    pub async fn add_metric(
        &self,
        run_id: i64,
        stage: &str,
        millis: u64,
        note: &str,
    ) -> Result<()> {
        sqlx::query("INSERT INTO metric (run_id, stage, millis, note) VALUES (?, ?, ?, ?)")
            .bind(run_id)
            .bind(stage)
            .bind(i64::try_from(millis).unwrap_or(i64::MAX))
            .bind(note)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn finish_run(&self, run_id: i64, outcome: &str) -> Result<()> {
        sqlx::query(
            "UPDATE run SET finished_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'), outcome = ?
             WHERE id = ?",
        )
        .bind(outcome)
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Make fusion.db know every concept and synonym of the packs; returns (domain, name) -> id.
    pub async fn sync_vocab(
        &self,
        vocab: &crate::vocab::Vocab,
    ) -> Result<BTreeMap<(String, String), i64>> {
        let mut tx = self.pool.begin().await?;
        let mut ids = BTreeMap::new();
        for pack in &vocab.packs {
            for c in &pack.concepts {
                let id: i64 = sqlx::query_scalar(
                    "INSERT INTO concept (domain, name, definition) VALUES (?, ?, ?)
                     ON CONFLICT (domain, name) DO UPDATE SET definition = excluded.definition
                     RETURNING id",
                )
                .bind(&pack.domain)
                .bind(&c.name)
                .bind(&c.definition)
                .fetch_one(&mut *tx)
                .await?;
                ids.insert((pack.domain.clone(), c.name.clone()), id);
                for (lang, list) in [("en", &c.aliases.en), ("fa", &c.aliases.fa)] {
                    for term in list {
                        sqlx::query(
                            "INSERT OR IGNORE INTO alias (concept_id, term, language) VALUES (?, ?, ?)",
                        )
                        .bind(id)
                        .bind(term)
                        .bind(lang)
                        .execute(&mut *tx)
                        .await?;
                    }
                }
            }
        }
        tx.commit().await?;
        Ok(ids)
    }

    /// Replace the open (not yet approved or rejected) results of a map with `outcome`.
    pub async fn save_outcome(
        &self,
        map_id: i64,
        outcome: &crate::vocab::Outcome,
        ids: &BTreeMap<(String, String), i64>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM mapping WHERE map_id = ? AND status = 'proposed'")
            .bind(map_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM proposal WHERE map_id = ? AND status = 'proposed'")
            .bind(map_id)
            .execute(&mut *tx)
            .await?;
        for m in &outcome.mapped {
            let Some(cid) = ids.get(&(m.domain.clone(), m.concept.clone())) else {
                continue;
            };
            sqlx::query(
                "INSERT INTO mapping (map_id, item_id, concept_id, confidence) VALUES (?, ?, ?, ?)
                 ON CONFLICT (map_id, item_id, concept_id) DO NOTHING",
            )
            .bind(map_id)
            .bind(&m.item_id)
            .bind(cid)
            .bind(m.confidence)
            .execute(&mut *tx)
            .await?;
        }
        for p in &outcome.proposals {
            let suggested = p
                .suggested
                .as_ref()
                .and_then(|c| ids.get(&(c.domain.clone(), c.concept.clone())));
            sqlx::query(
                "INSERT INTO proposal (map_id, item_id, name, suggested_concept_id, confidence)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (map_id, item_id) DO NOTHING",
            )
            .bind(map_id)
            .bind(&p.item_id)
            .bind(&p.entity)
            .bind(suggested)
            .bind(p.suggested.as_ref().map_or(0.0, |c| c.confidence))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Record an approval: the item maps to `concept_id` with full confidence; other open guesses go.
    pub async fn approve_item(&self, map_id: i64, item_id: &str, concept_id: i64) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM mapping WHERE map_id = ? AND item_id = ? AND concept_id <> ?")
            .bind(map_id)
            .bind(item_id)
            .bind(concept_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO mapping (map_id, item_id, concept_id, confidence, status)
             VALUES (?, ?, ?, 1.0, 'approved')
             ON CONFLICT (map_id, item_id, concept_id)
             DO UPDATE SET confidence = 1.0, status = 'approved'",
        )
        .bind(map_id)
        .bind(item_id)
        .bind(concept_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE proposal SET status = 'approved' WHERE map_id = ? AND item_id = ?")
            .bind(map_id)
            .bind(item_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Record a rejection of everything open for the item.
    pub async fn reject_item(&self, map_id: i64, item_id: &str) -> Result<u64> {
        let mut tx = self.pool.begin().await?;
        let a = sqlx::query("UPDATE mapping SET status = 'rejected' WHERE map_id = ? AND item_id = ? AND status = 'proposed'")
            .bind(map_id)
            .bind(item_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let b = sqlx::query("UPDATE proposal SET status = 'rejected' WHERE map_id = ? AND item_id = ? AND status = 'proposed'")
            .bind(map_id)
            .bind(item_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(a + b)
    }

    /// Items whose mapping or proposal was rejected, so a re-map keeps them out.
    pub async fn rejected_items(&self, map_id: i64) -> Result<Vec<String>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT item_id FROM mapping WHERE map_id = ? AND status = 'rejected'
             UNION SELECT item_id FROM proposal WHERE map_id = ? AND status = 'rejected'",
        )
        .bind(map_id)
        .bind(map_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Open proposals (and their count by status) for a map.
    pub async fn proposal_counts(&self, map_id: i64) -> Result<BTreeMap<String, i64>> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT status, count(*) FROM proposal WHERE map_id = ? GROUP BY status",
        )
        .bind(map_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }
}

impl Store {
    /// The best open guess for an item: (domain, concept name), from its mapping or its proposal.
    pub async fn open_guess(&self, map_id: i64, item_id: &str) -> Result<Option<(String, String)>> {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT c.domain, c.name FROM mapping m JOIN concept c ON c.id = m.concept_id
              WHERE m.map_id = ? AND m.item_id = ? AND m.status <> 'rejected'
              ORDER BY m.confidence DESC LIMIT 1",
        )
        .bind(map_id)
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?;
        if row.is_some() {
            return Ok(row);
        }
        let row = sqlx::query_as(
            "SELECT c.domain, c.name FROM proposal p JOIN concept c ON c.id = p.suggested_concept_id
              WHERE p.map_id = ? AND p.item_id = ?",
        )
        .bind(map_id)
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }
}
