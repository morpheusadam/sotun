# Sotun UI kit (web/)

React 19 + Vite 8 + TypeScript 6, pnpm. No UI framework: own components, own CSS tokens.

## Run

```
pnpm install
pnpm gen:client      # reads web/openapi.json by default, see below
pnpm dev             # add ?mock to the URL for the built-in mock server (no backend needed)
pnpm build           # tsc -b && vite build
```

`scripts/gen-client.ts` (Node type stripping, no extra deps) reads an OpenAPI 3.1 JSON file or URL and writes
`src/api/generated.ts`: schema types, `<Op>Args` / `<Op>Result`, `operations`, `createApi(runtime)`.
Usage: `node scripts/gen-client.ts [--in file] [--url spec-url] [--out file]`. Default input is `openapi.json`,
the spec the server emits (`sotun gen openapi -o web/openapi.json`); live: `pnpm gen:client --url http://localhost:PORT/api/openapi.json`.

## Layout

| Path | What |
|---|---|
| `src/theme` | `tokens.css` (`--sk-*` variables, light/dark), `ThemeProvider` (`data-theme`: light, dark, system) |
| `src/i18n` | en + fa messages, `useI18n()`: `t`, `tr`, `lang`, `dir`, number/date formatting, digits and calendar prefs |
| `src/lib` | `decimal.ts` (BigInt decimal strings, no JS floats), `jalali.ts` (own Jalali calendar), `cx.ts` |
| `src/components` | Button, Input, Select, DecimalInput (decimal/money), DateInput (Jalali popup), Table, Form layout, Kanban, Dialog, Toast, NavShell, PrefsMenu |
| `src/meta` | metadata types, `normalizeMeta` (synthesizes default views), `MetaProvider` |
| `src/views` | `ListView`, `FormView`, `KanbanView`, `ViewHost` (route to view), field helpers |
| `src/registry` | override registry, default widgets, default cell renderers |
| `src/api` | `runtime.ts` (transport, `ApiError`), `generated.ts` (generated), `index.tsx` (provider + hook) |
| `src/app` | `router.ts` (hash router), `session.tsx` (login, tenant, meta load), `AppShell.tsx` |
| `src/apps/index.ts` | entry point where an app registers its overrides |
| `src/dev` | mock server + banner for `?mock` |

## Routes (hash)

`#/` home, `#/{app}` app home, `#/{app}/p/{path}` custom page, `#/{app}/{model}?view=key` list or kanban,
`#/{app}/{model}/new`, `#/{app}/{model}/{id}`.

## Metadata the shell expects

`GET /api/v1/t/{slug}/meta` returns
`{ apps: AppDef[] }`, see `src/meta/types.ts`. A model carries `fields` (type, label, required, enum values,
`to` for refs, `scale`, `currency`, ...). Views are optional: for every model the kit synthesizes
`<model>.list`, `<model>.form` and, when an enum field exists, `<model>.kanban`. An app can declare
`views` with `kind: list | form | kanban` (columns, sort, filters, sections, group_by, card, ...).

## Override registry

Pass overrides to `<App overrides={...}>` (apps put them in `src/apps/index.ts` via `createRegistry`).
Lookup order, first match wins:

- Field widgets: `app.model.field`, then named widget (view field ref `widget`, then field def `widget`), then `type:<fieldtype>`, then `type:string`.
- Cell renderers: same pattern.
- Views: view def `renderer`, then `app.viewKey`, then `kind:<kind>`.
- Pages: `app/path`.

## i18n, RTL, digits

English and Persian. `dir` follows the language; all CSS uses logical properties. Persian digits and the
Jalali calendar are separate preferences (PrefsMenu). Dates are always stored as ISO Gregorian strings;
only display and input use the chosen calendar. Apps add messages with `extendMessages`.

## Conventions the server (M3) should follow

- List: `GET /api/v1/t/{slug}/{app}/{model}` with `limit`, `cursor`, `sort` (comma list, `-` = descending), `filter` (JSON filter; the search box becomes an `ilike` OR over the view's search fields, quick filters become `eq`); returns `{items, next_cursor}`.
- Update PATCHes only the changed fields with `If-Match: "<version>"`; a 412 (or 409) means conflict (the form offers reload). Delete sends the same `If-Match` header. Workflow state fields are read-only: Kanban moves and state changes call the transition capability (`POST /api/v1/t/{slug}/cap/{id}`, body `{id, version}`) listed under `workflows` in the meta.
- Decimal and money values travel as canonical strings.
- Errors are problem+json with `errors[{path, code, message}]`; `path` last segment maps to the field.
- Non-GET requests carry `X-Sotun: 1`.
