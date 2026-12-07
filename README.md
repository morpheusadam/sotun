# Sotun (ستون)

Agent-first, model-driven engine for multi-tenant business super-apps (Odoo / ERPNext class).
You describe an app in YAML (models, policies, workflows, views, reports); Sotun gives you the
tables, migrations, REST + OpenAPI, permissions, audit, workflow, views, reports, import/export,
notifications and live events. Every capability is reachable through three doors: **HTTP**,
**MCP** (for AI agents) and **CLI**.

> Status: **M1 done** (workspace, kernel, platform crates, server, CLI skeleton, web shell).
> M2-M7 follow, see [docs/ROADMAP.md](docs/ROADMAP.md) and [docs/STATUS.md](docs/STATUS.md).

## Quick start (Linux, Postgres 16+ on localhost)

```bash
cargo build --workspace -j 4                 # Rust 1.90+ (edition 2024)
tools/setup_db.sh < /path/to/pg-superuser-password   # roles sotun_owner + sotun_app, db sotun, .env
./target/debug/sotun migrate                 # platform schema (owner role)
./target/debug/sotun serve                   # http://127.0.0.1:8700
curl -s localhost:8700/healthz
curl -s -XPOST localhost:8700/api/v1/cap/sotun.system.ping
./target/debug/sotun caps --json             # every capability, every door
cd web && pnpm install && pnpm dev           # web shell on :5173 (proxies /api)
```

## Layout

| Path | What |
|---|---|
| `crates/sotun-types` | layer 0: `Error`, `FieldError`, `Principal`, `Door` |
| `crates/sotun-kernel` | capabilities, plugins, authorizer hook, event bus, extension points |
| `crates/sotun-core` | config, HTTP error (problem+json), secrets/cookies helpers |
| `crates/sotun-db` | pool, migrations, RLS-scoped transactions, audit |
| `crates/sotun-auth` | users, sessions, API tokens, CSRF |
| `crates/sotun-tenancy` | tenants (workspaces), members, roles, invites, `TenantCtx` |
| `crates/sotun-authz` | YAML policy engine (`PolicySet`, implements `Authorizer`) |
| `crates/sotun-jobs` | Postgres job queue + worker |
| `crates/sotun-notify` | in-app notifications + `Notifier` channels |
| `crates/sotun-realtime` | SSE stream of kernel events per tenant |
| `crates/sotun-model` | definition language (stub, M2) |
| `crates/sotun-store` | record storage trait (stub, M2) |
| `crates/sotun-engine` | turns an app definition into capabilities (stub, M2-M4) |
| `crates/sotun-mcp` | MCP door (stub, M3) |
| `crates/sotun-server` | HTTP door, assembles everything |
| `crates/sotun-cli` | `sotun` binary |
| `migrations/` | platform SQL migrations |
| `apps/` | app definitions loaded at start |
| `web/` | React + Vite web app (en / fa RTL) |
| `docs/` | architecture, rules, decisions, roadmap |

Read [AGENTS.md](AGENTS.md) before changing code. Licence: see [LICENSE](LICENSE).
