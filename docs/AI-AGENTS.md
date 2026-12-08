# Building apps with an AI agent

Describe an app in words; an agent writes the YAML definition; Sotun checks it, shows the change
and the database work, and (for a platform operator) installs it. **Sotun contains no LLM and
makes no model call.** The agent is whatever MCP client you already use (Claude, Cursor, a script).
Sotun gives it the tools and holds the line: the same validator, the same policies, a full audit
trail.

```text
describe -> agent writes files -> sotun.app.draft (fix until valid)
                               -> sotun.app.apply  dry run (read the DDL)
                               -> operator: sotun.app.apply dry_run=false -> restart -> use it
```

## The tools

Tool name = capability id with `.` replaced by `__` (`sotun.app.draft` is `sotun__app__draft`).
They are ordinary capabilities, so they are also REST calls (`POST /api/v1/t/{slug}/cap/sotun.app.draft`)
and CLI calls (`sotun call sotun.app.draft '<json>'`).

| Tool | Tier | Who | What it does |
|---|---|---|---|
| `sotun__app__list` | read | any signed-in member | Installed apps: version, title, model keys, `restart_required`. |
| `sotun__app__describe` | read | any signed-in member | One app definition (policies left out). |
| `sotun__model__list` | read | any signed-in member | Models with field count and the capability ids you can call now (`callable`). |
| `sotun__model__describe` | read | any signed-in member | One model: fields, workflow, views, reports, capabilities. |
| `sotun__app__source` | admin | workspace owner/admin | The YAML files of an installed app, exactly as written, with `policies.yaml`. |
| `sotun__app__draft` | draft | workspace owner/admin | Validate files. Writes nothing. Returns the change against the installed version. |
| `sotun__app__apply` | admin | owner/admin for a dry run; **platform operator** for a real apply | Plan the DDL; with `dry_run: false` install the app. |

### `files`

`draft` and `apply` take the whole definition as `files`: an object of relative path to YAML text.

```json
{ "files": {
    "app.yaml": "app: notes\nversion: 0.1.0\ntitle: { en: Notes }\nmodels:\n  note:\n    title: { en: Note }\n    fields:\n      title: { type: string, required: true }\n",
    "policies.yaml": "permit:\n  - roles: [member]\n    capabilities: [notes.note.*]\n"
} }
```

Allowed paths: `app.yaml` (required), `policies.yaml`, and
`<models|views|workflows|reports|notifications|jobs>/<key>.yaml`. File names use letters, digits,
`_`, `-` and `.`. Limits: 120 files, 256 KiB per file, 1 MiB in all. Send the **whole** app every
time, not a patch: anything missing from `files` is removed from the app. To evolve an app, call
`sotun__app__source`, change the text, send it all back.

### Draft: precise errors

A bad definition answers `isError: true` with a problem JSON (`code: validation.failed`) holding one
entry per problem. Shape problems (bad YAML, an unknown key or type, a missing key) come first, the
first one of each file; once every file parses, all rule problems come back at once:

```json
{ "code": "validation.failed", "errors": [
  { "path": "apps/notes/models/note.yaml/fields/title/type",
    "code": "definition.unknown_type",
    "message": "`strng` is not allowed here (line 3)",
    "hint": "did you mean `string`?" } ] }
```

`path` names the file and the key, `hint` says what to write. Fix them all and call draft again.
A valid draft returns `ok`, the counts, `installed_version` and `change`:

```json
{ "ok": true, "app": "notes", "version": "0.2.0", "installed_version": "0.1.0",
  "change": { "version": { "from": "0.1.0", "to": "0.2.0" }, "new_app": false,
    "models": { "added": [], "removed": [],
      "changed": { "note": { "fields_added": ["tags"], "fields_removed": [], "fields_changed": [], "other_changes": false } } } } }
```

The change is semantic (comments and formatting do not count). The whole catalog is checked too:
a reference to `shop.customer` is valid only while that app is installed.

### Apply: dry run first

`sotun__app__apply` runs the draft checks, then plans the database changes for the calling
workspace and answers:

```json
{ "dry_run": true, "applied": false, "app": "notes", "version": "0.2.0",
  "change": { "...": "as above" },
  "plan": { "schema": "t_...", "up_to_date": false, "destructive": false,
    "steps": [ { "kind": "safe", "app": "notes", "summary": "add column notes_note.tags", "sql": "ALTER TABLE ..." } ],
    "sql": "ALTER TABLE ...;" },
  "next": "Looks safe. An operator applies it with dry_run=false." }
```

Step kinds: `safe` (additive), `destructive` (drops a column or table), `notice`. **`dry_run` is
`true` unless you send `false`.** A dry run is open to workspace admins and writes nothing.

A real apply (`dry_run: false`) changes the whole instance (apps are shared by every workspace),
so it needs a **platform operator**: `sotun operator grant <email>` on the server. Anyone else gets
`403 app.apply_requires_operator`. Operator power comes only with a session: an operator's API token is refused too. A real apply:
1. refuses a plan that drops data unless you send `allow_destructive: true` (`409 app.destructive_change`, nothing written);
2. writes the files to `SOTUN_APPS_DIR/<app>/`, moving the previous version to
   `SOTUN_APPS_DIR/.history/<app>/<id>/` (nothing is ever deleted);
3. migrates the calling workspace (other workspaces migrate on first use);
4. writes one audit row (`sotun.app.apply`, target `sotun.app:<app>`);
5. answers `applied: true`, `files_changed`, `restart_required`.

If the migration fails the previous version is put back. Repeating the same files is a no-op
(`files_changed: false`).

**Restart.** The running server keeps serving the definitions it loaded at start-up.
After an apply, `restart_required` is `true`: restart `sotun serve` and the new REST routes, MCP
tools and web screens appear. Until then `sotun__app__list` shows `restart_required: true` for that
app and `sotun__model__list` shows `callable: false` for its new models. (Hot reload belongs to
`sotun dev`.)

## Prompt template

Give your agent this (fill in the brackets). It works with any MCP client connected to
`/mcp/<workspace>` with an admin token.

````text
You build and change apps on a Sotun server through its MCP tools. Sotun has no AI of its own:
you write the YAML, the tools check it.

Task: [describe the app or the change in plain words].

Rules
1. Start with sotun__me__whoami and sotun__app__list. If the app exists, call sotun__app__source
   and change those files; never start over.
2. Write the WHOLE definition as `files` (app.yaml, policies.yaml and one file per model, view,
   workflow, report, notification or job). Money and decimals are `type: money|decimal` with a
   `scale`, never floats. Field types: string text email phone url int decimal money bool date
   datetime enum ref many2many one2many json file. Use `ref` with `to: <model>` (or `app.model`).
3. Always write policies.yaml: say which roles may call which capabilities. Capabilities are
   `<app>.<model>.list|get|create|update|delete`. Roles: owner, admin, member, `<app>.<role>`.
4. Call sotun__app__draft. Read EVERY error: `path` is the file and key, `hint` is the fix.
   Repeat until `ok: true`. Do not guess keys; sotun__model__describe shows what exists.
5. Call sotun__app__apply (dry run is the default). Read `plan.steps`. If `plan.destructive` is
   true, STOP and tell me what would be dropped; do not pass allow_destructive on your own.
6. Do NOT call sotun__app__apply with dry_run=false. Show me the change and the plan; an operator
   installs it.
7. Finish with: what you changed (from `change`), the plan summary, and what I must do next.

Reference: the MCP resources sotun://apps and sotun://apps/{app}/models/{model} show what is
installed; sotun://docs/agent-guide is the short guide. Every YAML key is in definition-reference.md.
````

## YAML cheat sheet

Full reference: [definition-reference.md](definition-reference.md). The shortest useful app:

```yaml
# app.yaml
app: notes                       # key; becomes the folder name and the capability prefix
version: 0.1.0
title: { en: Notes, fa: یادداشت‌ها }
depends_on: []                   # apps this one references, e.g. [shop]
models:                          # a model may also live in models/<key>.yaml
  note:
    title: { en: Note, fa: یادداشت }   # required: the model's label
    display: title
    fields:
      title:  { type: string, required: true, max: 200 }
      body:   { type: text }
      status: { type: enum, values: [open, done], default: open, index: true }
      amount: { type: money, scale: 2, min: 0 }          # JSON value is a string "12.50"
      owner:  { type: ref, to: sotun.user }              # or to: other_model / to: app.model
```

```yaml
# policies.yaml
permit:
  - roles: [member]
    capabilities: [notes.note.list, notes.note.get, notes.note.create, notes.note.update]
  - roles: [notes.manager]
    capabilities: ["notes.*"]
```

Rules worth repeating to an agent: unknown keys are errors (a typo never does nothing); every
table also has `id`, `tenant_id`, `created_at`, `created_by`, `updated_at`, `updated_by`,
`archived_at` and `version`, so never declare them; renaming a field or model needs
`renamed_from`, or the plan shows a drop plus an add (a destructive step); a plain `viewer` is not
a role, write `notes.viewer`.

## Error codes of the authoring tools

| Code | HTTP | Meaning |
|---|---|---|
| `validation.failed` | 422 | The bundle is invalid. `errors[]` lists every problem with `path`, `code`, `hint`. |
| `validation.required`, `validation.wrong_type` | 422 | `files` is missing or is not an object of text. |
| `definition.app_missing` | 422 | `files` has no `app.yaml`. |
| `definition.bad_file_name` | 422 | A path is not one of the allowed names. |
| `definition.file_too_large`, `definition.too_many_files`, `definition.bundle_too_large` | 422 | A limit was passed. |
| `app.not_found`, `model.not_found` | 404 | The key is not installed; `detail` lists what is. |
| `app.apply_requires_operator` | 403 | A real apply by a user who is not a platform operator. |
| `app.destructive_change` | 409 | The plan drops data and `allow_destructive` was not sent. |
| `app.destructive_other_app` | 409 | `allow_destructive` was sent but the plan also drops data of another app; it covers only the app being applied. |
| `definition.duplicate_file` | 422 | `models/a.yaml` and `models/a.yml` (same stem twice). |
| `policy.parse`, `policy.roles_empty`, `policy.capabilities_empty`, `policy.bad_pattern` | 422 | `policies.yaml` is not a valid policy file (checked at draft time, because a bad one would stop the server from starting). |
| `policy.foreign_capability` | 422 | A `policies.yaml` pattern names a capability outside the app (`*`, `sotun.*`, another app). Refused by draft and apply, exactly as the server refuses it at start-up; scope it to `<app>.*`. |
| `app.apply_needs_owner` | 503 | The server runs without the owner database credential (the default for `sotun serve`), so it cannot plan or migrate. Draft still works; install the folder and run `sotun plan` / `sotun migrate` with the owner role. |
| `authz.denied` | 403 | The caller's role cannot use the tool (draft, apply and source are admin-only). |

An operator-run agent may be allowed step 6; keep `allow_destructive` a human decision.

## Safety model

- **Same policies.** The agent acts as its user: tenant isolation, roles, field masks and the audit
  trail apply to every call, the same as for a person.
- **No path from text to disk except through the validator.** Bundles are parsed in memory first.
  Nothing invalid is written; `app.yaml`'s key decides the folder name and must match
  `^[a-z][a-z0-9_]{0,62}$`.
- **Install is an operator action.** Admins can read, draft and dry-run; they cannot change the
  instance.
- **Nothing is deleted.** Old versions stay in `.history/`, failed installs are kept as
  `<id>-failed` there.
- **One real apply at a time** per server process.
- Error messages are English; this guide is also in Persian: [fa/AI-AGENTS.md](fa/AI-AGENTS.md).

## Not built here

Hot reload of definitions (the `dev` pillar), a UI for reviewing a draft, applying to every
workspace at once (they migrate on first use), and any LLM call inside Sotun.
