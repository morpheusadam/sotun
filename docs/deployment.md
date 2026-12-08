# Deployment

Four ways to run Sotun, from simplest to most isolated. All of them need PostgreSQL 16 or newer
and a reverse proxy in front for TLS (see the end of this page).

| Way | When to use it |
|---|---|
| Binary on a developer machine | Try it, write an app. See `getting-started.md`. |
| systemd service (`packaging/install.sh`) | One Linux server, PostgreSQL on the same host or nearby. |
| Container image plus compose | You already run podman or Docker; you want the database in the same stack. |
| Pod with `podman kube play` | Same, but declared as Kubernetes YAML (also a path to a real cluster). |

## 1. Build

```bash
cargo build --release -p sotun-cli      # target/release/sotun, one static-ish 13 MB binary
cd web && pnpm install && pnpm build    # web/dist, the browser app (optional)
```

The release profile uses `opt-level = 3`, thin LTO, 4 codegen units and stripped symbols. A cold build takes several minutes on 4 cores; an incremental build about two.
Build one workspace at a time: the compiler uses all the memory it is given.

## 2. Database

The server needs an empty database and two login roles. Neither may be a superuser or have
`BYPASSRLS` (see `security.md`).

**On a database you control**, run the helper once with the superuser password on stdin:

```bash
tools/setup_db.sh < /path/to/superuser-password-file     # writes .env with both URLs, mode 600
```

> Warning. `setup_db.sh` is safe to repeat only from the repository that holds the `.env` it wrote.
> Run from a copy of the repository without that `.env`, it creates new random passwords and
> resets the passwords of the existing roles, which locks out the running server. Keep the `.env`
> with the script, or copy the URLs elsewhere first.

**By hand**, as a superuser:

```sql
create role sotun_owner with login nobypassrls password '...';
create role sotun_app   with login nobypassrls password '...';
create database sotun owner sotun_owner;
revoke all on database sotun from public;
grant connect on database sotun to sotun_app;
\c sotun
revoke create on schema public from public;
```

**With the container stack** the init script `packaging/postgres-init/01-sotun-roles.sh` does this on
the first start, from the three passwords in `packaging/.env`.

Then `sotun migrate` (run by the unit and the container entrypoint) creates the `sotun` schema,
grants `sotun_app` what it needs, and creates the tenant schemas and tables of your apps.

Back up with `pg_dump`. The dump is complete: there is no other state except uploaded or
generated files in `SOTUN_DATA_DIR`.

```bash
pg_dump -Fc -h 127.0.0.1 -U sotun_owner sotun > sotun-$(date +%F).dump
```

## 3. systemd

```bash
sudo packaging/install.sh                  # installs to /opt/sotun, user "sotun", unit sotun.service
sudo $EDITOR /etc/sotun/sotun.env          # fill in the two database URLs and SOTUN_PUBLIC_URL
sudo systemctl enable --now sotun
curl -s http://127.0.0.1:8700/healthz
sudo -u sotun /opt/sotun/bin/sotun doctor  # config, database reachability, loaded apps
```

Layout:

| Path | Content |
|---|---|
| `/opt/sotun/bin/sotun` | the binary |
| `/opt/sotun/apps/` | app definitions; the reference apps are copied once, then yours to edit |
| `/opt/sotun/web/dist/` | the browser app |
| `/etc/sotun/sotun.env` | configuration (mode 0640, root:sotun) |
| `/var/lib/sotun/` | data directory (mode 0700) |

The unit runs `sotun migrate` before `serve` (`ExecStartPre`), so an upgrade is: build, run
`install.sh` again, `systemctl restart sotun`. `install.sh` never overwrites `sotun.env` or an
existing `apps/` folder. `--no-apps` skips the reference apps. `--uninstall` removes the binary,
web files and unit and keeps config, data and apps.

Without root, `packaging/install.sh --user` installs a per-user service under `~/.local/share/sotun`
and `~/.config/sotun`. Run `loginctl enable-linger $USER` if it should start without a login.

`DESTDIR=/tmp/stage sudo -E packaging/install.sh` stages a system install into a folder, for
packaging or a dry run.

Check the sandbox with `systemd-analyze security sotun`. WASM plugins run on the interpreter by default and work
under `MemoryDenyWriteExecute=yes`. Only if you set `SOTUN_WASM_BACKEND=native` (JIT, faster) remove that line.

## 4. Container

Build (the Containerfile compiles inside the image, so the host needs no Rust or Node):

```bash
podman build -f packaging/Containerfile -t localhost/sotun:latest .
```

Stages: Node builds `web/dist`, Rust builds the binary, and a `debian:bookworm-slim` runtime holds
the binary, the reference apps, the web files and `curl` for the health check. It runs as the
unprivileged user 10001. Data goes to the volume `/data`. Port 8700 is the default.

The entrypoint turns `SOTUN_APP_PASSWORD`, `SOTUN_OWNER_PASSWORD` and `SOTUN_DB_HOST` into the two
database URLs (so you do not have to URL-encode them yourself; use URL-safe passwords such as
`openssl rand -hex 24`), waits for the database with up to 20 migrate retries, and then starts the
server. Any other first argument goes to the CLI: `podman run --rm localhost/sotun doctor`.

### Compose

```bash
cp packaging/.env.example packaging/.env        # set the three passwords: openssl rand -hex 24
podman compose -f packaging/compose.yaml up -d --build      # or: docker compose -f ...
podman compose -f packaging/compose.yaml exec sotun sotun doctor
```

The stack has Postgres 16 (no published port) and Sotun on `127.0.0.1:8700`. The Sotun container
runs with a read-only root file system, a tmpfs `/tmp`, all capabilities dropped and
`no-new-privileges`. To use your own apps instead of the reference ones, uncomment the bind mount
`../apps:/app/apps:ro,z`.

### Pod from Kubernetes YAML

```bash
$EDITOR packaging/kube.yaml      # replace the three CHANGE_ME values, each with its own `openssl rand -hex 24`
podman kube play packaging/kube.yaml
podman kube down packaging/kube.yaml            # stop it; volumes are kept
```

`packaging/kube.yaml` holds a Secret, a ConfigMap with the role-creation script, two volume claims
(`sotun-pgdata` 10 Gi, `sotun-data` 5 Gi) and one Pod with a `postgres:16` and a `sotun` container
sharing localhost. It publishes 8700 on 127.0.0.1 only. The image `localhost/sotun:latest` must exist
(`imagePullPolicy: Never`); on a real cluster push the image to a registry and change that field.
The three CHANGE_ME values (`postgres-password`, `owner-password`, `app-password`) must be three
different secrets; do not put the file with real values into version control.

## 5. Configuration

| Variable | Default | Meaning |
|---|---|---|
| `SOTUN_DATABASE_URL` | none | Runtime URL, role `sotun_app`. Required. |
| `SOTUN_OWNER_DATABASE_URL` | none | Migration URL, role `sotun_owner`. Needed by `migrate` only. |
| `SOTUN_BIND` | `127.0.0.1:8700` | Address and port to listen on. |
| `SOTUN_ENV` | `dev` | `prod` makes the session cookie `Secure` (needs https or `http://localhost`). |
| `SOTUN_PUBLIC_URL` | none | The URL users open. Used in invite and notification links and in the MCP origin check. |
| `SOTUN_DATA_DIR` | `./data` | Files the engine writes. |
| `SOTUN_APPS_DIR` | `./apps` | Where app folders are read from. |
| `SOTUN_DB_POOL_MAX` | `20` | Maximum database connections in the pool. |
| `SOTUN_TRUST_PROXY` | off | `1`, `true`, `yes` or `on`: take the client address for rate limits from `X-Forwarded-For`. Set it only behind a proxy you control that overwrites that header. |
| `SOTUN_MAX_TENANTS_PER_USER` | `10` | Most workspaces one user can create. |
| `SOTUN_REQUEST_TIMEOUT_SECS` | `60` | A request that takes longer is answered with `408`. |
| `SOTUN_BODY_LIMIT_BYTES` | `8388608` | Largest request body (8 MiB). A larger body is a `400 request.invalid_json`, not a 413. |
| `SOTUN_WASM_BACKEND` | `interpreter` | How WASM plugins run: `interpreter` (works under `MemoryDenyWriteExecute`) or `native` (JIT, faster, needs that line removed). Anything else stops the start. |
| `SOTUN_BODY_LIMIT_BYTES` | `8388608` | Largest request body (8 MiB; a base64 upload through `/cap` or MCP is about a third bigger than the file, so raise this to about 1.4 times `SOTUN_FILES_MAX_BYTES` if those doors must take full-size files). A larger body is a `400 request.invalid_json`, not a 413. |
| `SOTUN_FILES_BACKEND` | `local` | `local` (disk) or `s3` (any S3-compatible store, path-style). |
| `SOTUN_FILES_DIR` | `<SOTUN_DATA_DIR>/files` | Folder of the local backend; back it up with the database. |
| `SOTUN_FILES_MAX_BYTES` | `10485760` | Largest upload (10 MiB); larger is `413 file.too_large`. Keep `SOTUN_BODY_LIMIT_BYTES` in step: the files route has its own limit. |
| `SOTUN_FILES_ALLOWED_TYPES` | images, pdf, text, csv, json, zip, Office | Comma list of media types; `image/*` works. Anything else is `415 file.type_not_allowed`. |
| `SOTUN_FILES_S3_ENDPOINT`, `_BUCKET`, `_ACCESS_KEY`, `_SECRET_KEY` | none | Required with `SOTUN_FILES_BACKEND=s3`; `_REGION` (default `us-east-1`) and `_PREFIX` are optional. |
| `SOTUN_SMTP_URL`, `SOTUN_SMTP_FROM` | off | Set both to turn on the `email` notification channel. `smtps://user:pass@host:465` or `smtp://host:587?tls=required`. |
| `SOTUN_WEBHOOK_URL`, `SOTUN_WEBHOOK_SECRET` | off | Set both to turn on the `webhook` channel. https only (http for localhost); the secret needs 16+ characters and signs every body. |
| `RUST_LOG` | `info` | Log filter, for example `info,sqlx=warn,tower_http=info`. |

For the command line only: `SOTUN_SERVER` (server URL), `SOTUN_TOKEN` (API token) and
`SOTUN_PASSWORD` (for `login --password-stdin` scripts).

Fixed values: statement timeout 15 s, database acquire timeout 5 s, session length 30 days.

### Sizing the pool

Each in-flight request holds one connection for its transaction. A pool of 20 served about 600
requests per second of 50-row lists on 4 cores in our test (`performance.md`). Raise
`SOTUN_DB_POOL_MAX` only if PostgreSQL has room: the total over all Sotun processes must stay below
`max_connections` minus a margin for admin sessions and the migration step.

## 6. TLS, rate limits, headers

The binary speaks plain HTTP. In front of it, put Caddy, nginx, Traefik or a cloud load balancer.
A minimal Caddyfile:

```
sotun.example.com {
    encode zstd gzip
    reverse_proxy 127.0.0.1:8700
}
```

Things the proxy should do:

- Terminate TLS and redirect http to https. Set `SOTUN_ENV=prod` and `SOTUN_PUBLIC_URL=https://...`.
- Rate-limit `POST /api/v1/auth/login` and `/api/v1/auth/signup` (the engine does not count
  failures). For example, nginx: `limit_req_zone $binary_remote_addr zone=login:10m rate=10r/m;`
  and `limit_req zone=login burst=5 nodelay;` on those two locations.
- Pass `Host` and `X-Forwarded-For` unchanged. Do not buffer `GET /api/v1/t/{slug}/events` (the
  server-sent events stream): in nginx, `proxy_buffering off;` for that location.
- Keep the request timeout at or above `SOTUN_REQUEST_TIMEOUT_SECS`.

The command line works over https like any client: `sotun --server https://sotun.example.com ...`.

## 7. Operating

| Task | Command |
|---|---|
| Is it alive? | `curl -s http://127.0.0.1:8700/healthz` |
| Quick check (config, database reachable, apps load) | `sotun doctor` |
| Are the roles safe? | `psql -c "select rolname, rolsuper, rolbypassrls from pg_roles where rolname like 'sotun_%'"` must show `f` and `f` |
| Validate definitions before a deploy | `sotun validate apps/` |
| See the DDL for a workspace, or for a new one | `sotun plan --tenant <workspace uuid>` or `sotun plan --fresh` |
| Apply migrations | `sotun migrate` (`--tenant <uuid>` for one workspace, `--platform-only` to skip the apps, `--allow-destructive` only after reading the plan) |
| Logs | `journalctl -u sotun -f` or `podman logs -f <container>` |
| Upgrade | build, `install.sh` or `podman build`, restart; migrations run on start |
| Backup | `pg_dump -Fc`, plus a copy of `SOTUN_DATA_DIR` |
| Restore | `pg_restore -d sotun --clean --if-exists --no-owner`, then `sotun migrate` and `sotun doctor` |

Run `sotun plan --fresh` from the repository (or a directory that holds `apps/`): started from
another working directory it may not find the apps.

Drops (tables, columns, constraints) are not executed by `migrate`: they stay in the plan until you
pass `--allow-destructive`. Take a dump first.

## What is verified, what is not
Verified on Fedora (4 cores, rootless podman) with PostgreSQL 18: the release binary, the system and
user systemd units, the staged `install.sh` and the load check in `performance.md`. Also checked:
`cargo build --locked` passes (the Containerfile builds with `--locked`), `entrypoint.sh` passes
`sh -n`, and `compose.yaml` and `kube.yaml` parse as YAML.

**Not verified: the container image was never built and the compose and kube files were never
started.** The machine that produced this release reaches Docker Hub only through a slow proxy, and
the `node` and `rust` base images did not finish downloading. The container files follow the same
design as the verified native install, but treat the first `podman build` on your machine as the
real test, and report what breaks. The compose and kube files pin PostgreSQL 16; the native checks
ran on PostgreSQL 18.
