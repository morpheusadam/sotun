# Sotun (ستون)

An engine for multi-tenant business apps, built for AI agents as much as for people. You describe
an app in YAML (models, views, workflows, reports, policies) and Sotun gives you the tables and
migrations, a REST API with OpenAPI, permissions with row-level security, audit, workflows,
computed fields, reports, import and export, notifications and live events. Anything YAML cannot
say goes in a Rust plugin.

Every capability is reachable through three doors that share one authorisation check: **HTTP**,
**MCP** (for AI agents) and **CLI**.

> Status: milestones M1 to M7 are done: the PostgreSQL server edition with engine, three doors,
> browser UI kit, reference apps (CRM, accounting, portal), packaging and documentation. M8 is
> mostly built: an embedded SQLite record store (store level; `sotun serve` still needs
> PostgreSQL), the server half of local-first sync, sandboxed WASM plugins, app-from-prompt over
> MCP, the `sotun dev` hot-reload loop, files, full-text search, and email and webhook channels.
> Not built yet: agents defined in YAML, OAuth/OIDC login, Telegram/SMS/push channels, and the
> sync client. See [docs/STATUS.md](docs/STATUS.md) for what is verified and what is not, and
> [docs/ROADMAP.md](docs/ROADMAP.md) for what comes next.
> Persian: [README.fa.md](README.fa.md).

## Quick start (Linux, PostgreSQL 16+ on localhost)

```bash
cargo build --release -p sotun-cli                    # Rust 1.90+, one 13 MB binary
tools/setup_db.sh < /path/to/pg-superuser-password    # roles sotun_owner + sotun_app, db, .env
./target/release/sotun migrate                        # platform schema and app tables
./target/release/sotun serve                          # http://127.0.0.1:8700
curl -s localhost:8700/healthz
./target/release/sotun caps --json                    # every capability, every door
cd web && pnpm install && pnpm build                  # browser app (served from web/dist)
```

Full walk-through: [docs/getting-started.md](docs/getting-started.md). To build your own app in
about ten minutes: [docs/writing-an-app.md](docs/writing-an-app.md).

## What an app looks like

```yaml
# apps/library/models/book.yaml
title: { en: Book, fa: کتاب }
fields:
  title:  { type: string, required: true, max: 200 }
  status: { type: enum, values: [available, lent, lost], default: available }
```

Run `sotun validate` and `sotun migrate`, and the model has the capabilities
`library.book.list|get|create|update|delete|restore`, REST routes, MCP tools, a list view and a form.

## Run it for real

| Way | Command |
|---|---|
| systemd | `sudo packaging/install.sh` |
| Container with Postgres | `podman compose -f packaging/compose.yaml up -d --build` |
| Pod from Kubernetes YAML | `podman kube play packaging/kube.yaml` |

Details, TLS and backups: [docs/deployment.md](docs/deployment.md). Read
[docs/security.md](docs/security.md) before exposing an instance: TLS and a login rate limit are
the proxy's job.

## Documentation

English: [docs/README.md](docs/README.md). Persian: [docs/fa/README.md](docs/fa/README.md).

## Layout

| Path | What |
|---|---|
| `crates/sotun-types`, `-kernel`, `-core` | errors and principals; capabilities, plugins, events; config and HTTP errors |
| `crates/sotun-db`, `-auth`, `-tenancy`, `-authz` | pool and RLS transactions; users, sessions, tokens; workspaces and roles; policies |
| `crates/sotun-jobs`, `-notify`, `-realtime` | job queue; notifications; server-sent events |
| `crates/sotun-model`, `-store`, `-io`, `-engine` | definition language; Postgres storage; CSV/JSON; the app engine |
| `crates/sotun-sqldump` | streaming reader for MySQL/MariaDB and SQLite dump files |
| `crates/sotun-server`, `-mcp`, `-cli` | the HTTP, MCP and CLI doors |
| `apps/` | reference apps: crm, accounting, portal |
| `web/` | React + Vite app and UI kit (English and Persian RTL) |
| `packaging/` | systemd units, install script, Containerfile, compose, pod YAML |
| `migrations/` | platform SQL |
| `docs/` | documentation, decisions, roadmap |

Read [AGENTS.md](AGENTS.md) before changing code. Licence: MIT or Apache-2.0, see [LICENSE](LICENSE).

<!-- jala:footer:start -->
---

### Connect & support

- Website: [bineret.com](https://bineret.com)
- Telegram: [@Bineretweb](https://t.me/Bineretweb)
- GitHub: [@morpheusadam](https://github.com/morpheusadam)
- Donate (crypto: USDT, BTC, ETH): https://github.com/morpheusadam/.github/blob/main/DONATE.md

If this project is useful to you, a star helps other people find it.
<!-- jala:footer:end -->
