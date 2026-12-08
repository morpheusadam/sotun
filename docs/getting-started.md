# Getting started

This page takes you from a clean machine to a running Sotun with the sample CRM app, then shows
the three ways to talk to it. About 15 minutes, most of it compiling.

## What you need

- Linux (or macOS) with **Rust 1.90 or newer** (edition 2024), `git`, and **PostgreSQL 16 or newer**
  that you can reach on localhost. Podman or Docker can give you Postgres: see "No Postgres yet" below.
- Node 22+ and `pnpm` only if you want to build or hack on the web app in `web/`.
- 4 GB of RAM is plenty. The server uses about 50 MB.

## 1. Build

```bash
git clone https://github.com/morpheusadam/sotun && cd sotun
cargo build --release -p sotun-cli -j 4          # target/release/sotun, about 2 minutes
```

For development use `cargo build --workspace -j 4` and `./target/debug/sotun`.

## 2. Database

Sotun uses two PostgreSQL roles. This is deliberate and is what makes tenant isolation work:

| Role | Used for | Rights |
|---|---|---|
| `sotun_owner` | migrations and per-tenant DDL (`sotun migrate`) | owns the `sotun` schema and the database, **no** `BYPASSRLS` |
| `sotun_app` | everything at runtime | login only, cannot change schema, **no** `BYPASSRLS`, bound by row level security |

`tools/setup_db.sh` creates both roles and the `sotun` database and writes the two connection URLs
into `.env`. It reads the PostgreSQL superuser password from standard input:

```bash
tools/setup_db.sh < /path/to/superuser-password-file
```

> Run `tools/setup_db.sh` only from the repository you want to configure. It takes existing role
> passwords from the `.env` **of its own repository root**; if it finds none it generates new
> ones and resets the two roles on that cluster. Running a copy of the repo against a cluster that
> another checkout uses would change the passwords under it.

Doing it by hand instead: see `packaging/postgres-init/01-sotun-roles.sh`, which is the same SQL.

### No Postgres yet

```bash
tools/dev_db.sh            # a throw-away Postgres 16 in rootless podman on 127.0.0.1:55432, or a local initdb cluster
```

This is for development only. For anything real use `packaging/compose.yaml` (see `deployment.md`).

## 3. Configure and start

```bash
cp .env.example .env       # skip if setup_db.sh already wrote it
$EDITOR .env               # SOTUN_DATABASE_URL (sotun_app) and SOTUN_OWNER_DATABASE_URL (sotun_owner)

./target/release/sotun doctor      # config, database and loaded apps
./target/release/sotun migrate     # platform schema, then every workspace's app tables
./target/release/sotun serve       # http://127.0.0.1:8700
```

Check it:

```bash
curl -s localhost:8700/healthz
curl -s -XPOST localhost:8700/api/v1/cap/sotun.system.ping
```

The three apps in `apps/` (`crm`, `accounting`, `portal`) are loaded at start. `serve` must be run
from a directory that contains `apps/` and, for the web app, `web/dist/` (or set `SOTUN_APPS_DIR`).
App definitions are read at start: after editing YAML, run `sotun validate`, then `sotun migrate`, then restart.

## 4. Create a user, a workspace and some data

A **workspace** (called a tenant in the code and the API) is the unit of isolation: its data lives in its own
PostgreSQL schema and cannot be seen from another one.

```bash
H='Content-Type: application/json'
# sign up (the password needs at least 10 characters; the reply holds a session token)
curl -s -XPOST localhost:8700/api/v1/auth/signup -H "$H" \
  -d '{"email":"you@example.com","password":"a long passphrase","display_name":"You"}'

# log in again later and keep the token
SESSION=$(curl -s -XPOST localhost:8700/api/v1/auth/login -H "$H" \
  -d '{"email":"you@example.com","password":"a long passphrase"}' | python3 -c 'import sys,json;print(json.load(sys.stdin)["token"])')

# create a workspace
curl -s -XPOST localhost:8700/api/v1/tenants -H "$H" -H "Authorization: Bearer $SESSION" \
  -d '{"slug":"demo","name":"Demo"}'
```

Load the sample data (every call goes through the public REST door):

```bash
SOTUN_SERVER=http://127.0.0.1:8700 SOTUN_TOKEN=$SESSION SOTUN_TENANT=demo python3 tools/seed_apps.py crm
```

Make a long-lived API token for scripts and agents (needs a login session, an API token cannot mint tokens):

```bash
curl -s -XPOST localhost:8700/api/v1/auth/tokens -H "$H" -H "Authorization: Bearer $SESSION" \
  -d '{"name":"laptop","expires_in_days":90}'     # the clear stn_... value is shown once
export SOTUN_TOKEN=stn_...
```

## 5. Use it

```bash
# REST: list companies
curl -s -H "Authorization: Bearer $SOTUN_TOKEN" 'localhost:8700/api/v1/t/demo/crm/company?limit=5'

# CLI: any capability by id
./target/release/sotun --server http://127.0.0.1:8700 call crm.company.list --tenant demo --json '{"limit":5}'

# MCP: point an agent at it (see usage.md)
```

Open the web app: `cd web && pnpm install && pnpm dev` (port 5173, proxies `/api`), or serve the
built `web/dist/` from the same server. Sign in with the account you created.

## Where to go next

| I want to... | Read |
|---|---|
| call the API from code or an agent | [usage.md](usage.md) |
| build my own app | [writing-an-app.md](writing-an-app.md), then [definition-reference.md](definition-reference.md) |
| understand the pieces | [architecture.md](architecture.md) |
| run it in production | [deployment.md](deployment.md), [security.md](security.md) |
| extend the engine in Rust | [hooks.md](hooks.md) |
| a quick answer | [faq.md](faq.md) |
