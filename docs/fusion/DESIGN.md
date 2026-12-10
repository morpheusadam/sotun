# Sotun Fusion: design

Fusion turns a foreign repository into facts, compares those facts with other repositories, and
rebuilds the approved parts as Sotun modules. It gets faster with every repo because vocabulary,
recipes, tests and timings are kept. It never merges on its own: a person or agent approves the plan.

## 1. Pipeline

| Stage | Input | Output | Runs repo code? |
|---|---|---|---|
| analyze | repo path | capability map (JSON + `fusion.db`) | no |
| map | capability map + vocabulary | mappings repo item -> concept, with confidence | no |
| gap | 2+ mapped repos | has / overlap / conflict / missing report | no |
| plan | gap report | `fusion-plan.yaml`, `approved: false` | no |
| generate | approved plan + recipes | Sotun app folder (definition YAML, plugins) | no |
| verify | golden cases | pass/fail per case against the generated module | original only, isolated |
| learn | the run | new recipes, aliases, fixes, stage timings | no |

Rules:
- `generate` refuses a plan with `approved: false` or one whose inputs changed since approval
  (the plan stores the content hash of every map it used).
- Analysis only reads files. Running a repo (stack detection + runner, golden recording) happens in
  an isolated sandbox with no secrets and no network unless the run profile asks for it.
- Licence gate: `permissive` repos (MIT, Apache, BSD, ISC) may feed `generate`. `copyleft`
  (GPL, LGPL, AGPL) and `unknown` repos are analysed and run as external processes only.

## 2. Parser choice

| Option | Licence | Verdict |
|---|---|---|
| tree-sitter (Rust crates) | MIT | **Default.** Error tolerant, no target toolchain, grammars for Python, TS/JS, PHP; queries are data. |
| ast-grep | MIT | Built on tree-sitter; its pattern syntax may be used later for user recipes. Not needed yet. |
| SCIP / LSIF | Apache-2.0 | Precise cross references, but each indexer needs the repo's own toolchain and installed dependencies. Optional later input. |
| Semgrep rules | engine LGPL-2.1, registry rules restricted | External process in another language; not embeddable, rules not reusable. Not used. |

Grammar crates compile C, so building `sotun-fusion` needs a C compiler. It is therefore its own
crate behind a CLI feature, and the server build does not depend on it.

## 3. Crate and doors

`crates/sotun-fusion` depends on `sotun-types`, `sotun-model` (the generator targets the definition
language) and `sotun-kernel` (it exposes a `Plugin`). Nothing below depends on it.

```
src/map.rs      capability map types (serde), schema round trip
src/store.rs    fusion.db
src/analyze/    one module per language + one per framework
src/vocab.rs    concepts, aliases, matcher
src/gap.rs      report + plan
src/gen/        recipes -> definition files
src/golden.rs   record and replay
src/plugin.rs   capabilities fusion.<aggregate>.<verb>
```

CLI: `sotun fusion init|analyze|map|gap|plan|approve|generate|verify|stats`. MCP tools are the same
capabilities. Capabilities that take a local path are exposed on the CLI and local MCP doors only,
never over HTTP. `approve` is a separate capability so a token can be denied it.

## 4. Data model

### 4.1 Capability map (one JSON document per repo revision)

`repo` {name, url, revision, licence, licence_class, languages, stack}, then lists of:

| List | Item fields |
|---|---|
| entities | name, fields[{name, type, source_type, required, unique, default}], source |
| relations | from, to, kind (many_to_one, one_to_one, many_to_many), field |
| endpoints | method, path, handler, params, auth, entity |
| functions | name, signature, doc, entity refs |
| commands | name, args[{name, type, required, default}] |
| config | key, default, secret (bool; values of secret keys are never stored) |
| screens | name, route, kind (list, form, detail, dashboard), entity |
| dependencies | name, version, ecosystem |

Every item has `id` (stable: `kind:path:qualified_name`) and `source` {file, line}.

### 4.2 `fusion.db` (SQLite)

Path: `SOTUN_FUSION_DB`, default `~/.local/share/sotun/fusion.db`. One file for all projects, since
learning must cross projects. It is not tenant data.

| Table | Columns (main) |
|---|---|
| repo | id, name, url, path, licence, licence_class |
| map | id, repo_id, revision, hash, document (JSON), created_at |
| concept | id, domain, name, definition |
| alias | concept_id, term, language, stack, weight |
| mapping | map_id, item_id, concept_id, confidence, status (proposed, approved, rejected) |
| recipe | id, name, version, stack, body (YAML), uses, failures |
| run | id, repo_id, started_at, finished_at, outcome |
| metric | run_id, stage, millis, note |

## 5. Recipe format

Declarative YAML. A recipe holds tables and names built-in transforms; it can not carry code.

```yaml
recipe: django-model-to-sotun-model
version: 1
stack: django
match: { list: entities }
types:                     # source_type -> Sotun field type
  CharField: string
  TextField: text
  DecimalField: decimal
  ForeignKey: reference
names: { model: snake, field: snake }
skip_fields: [id, created_at, updated_at]   # the engine provides these
emit: sotun.model          # built-in emitter
```

An unknown `source_type` is reported as unmapped, never guessed. A fix made by hand is saved back as
a new recipe version, which the next repo on the same stack picks up first.

## 6. Learning and the speed target

Each run writes one `run` row and a `metric` row per stage. `sotun fusion stats` shows time per
repo, share of items mapped without help, and recipe reuse. Targets: TradingAgents usable in under
30 minutes; the third repo of a known stack at least 2x faster than the first.
`docs/fusion/METRICS.md` is the human record.
