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

The two roles are used by two different processes. `sotun serve` (the web server) connects only as
`sotun_app` and never holds the owner credential. A second process, `sotun provisioner`, holds the
owner (DDL) credential: it applies migrations and creates or updates a workspace schema when the
server asks for one (a row in `sotun.provision_requests` plus `pg_notify('sotun_provision')`).
While the provisioner is down, an already provisioned workspace keeps working; a brand new or
out-of-date one answers `503 store.provisioning` with `Retry-After` until the provisioner runs.
A bug or injection in the web server therefore cannot run DDL or read around row level security
with the owner role.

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
sudo $EDITOR /etc/sotun/sotun.env          # app database URL and SOTUN_PUBLIC_URL (no owner credential)
sudo $EDITOR /etc/sotun/provisioner.env    # owner and app database URLs (mode 0600 root:root)
sudo systemctl enable --now sotun-provisioner sotun
curl -s http://127.0.0.1:8700/healthz
sudo -u sotun /opt/sotun/bin/sotun doctor  # config, database reachability, loaded apps
```

Layout:

| Path | Content |
|---|---|
| `/opt/sotun/bin/sotun` | the binary |
| `/opt/sotun/apps/` | app definitions; the reference apps are copied once, then yours to edit |
| `/opt/sotun/web/dist/` | the browser app |
| `/etc/sotun/sotun.env` | web server configuration, app credential only (mode 0640, root:sotun) |
| `/etc/sotun/provisioner.env` | owner and app credentials of the provisioner (mode 0600, root:root) |
| `/var/lib/sotun/` | data directory (mode 0700) |

Two units: `sotun-provisioner.service` (runs `sotun migrate` in `ExecStartPre`, then `sotun
provisioner`; `DynamicUser=yes`, and systemd reads its env file as root, so the web server account
cannot read the owner password) and `sotun.service` (`sotun serve`, ordered after the provisioner).
An upgrade is: build, run `install.sh` again, `systemctl restart sotun-provisioner sotun`.
`install.sh` never overwrites `sotun.env`, `provisioner.env` or an existing `apps/` folder. If an
older `sotun.env` still has `SOTUN_OWNER_DATABASE_URL`, move that line to `provisioner.env` (the
installer warns; the server ignores it anyway). `--no-apps` skips the reference apps. `--uninstall`
removes the binary, web files and units and keeps config, data and apps.

Without root, `packaging/install.sh --user` installs per-user services under `~/.local/share/sotun`
and `~/.config/sotun`. Run `loginctl enable-linger $USER` if it should start without a login. Both
user services run as the same account, so file modes cannot hide the owner credential from the web
server there; the process still never reads it, but use the system install or the containers when you
need that separation as a hard boundary.


### Your own product, several instances, no root

An app built on `sotun_server::host::AppHost` installs with the same script:

```sh
packaging/user-pg.sh --name shop --port 55433          # private PostgreSQL cluster, roles, dump timer
packaging/install.sh --user --name shop --binary target/release/shop-server --apps apps --web web/dist
```

`--name` renames the folders and units (`~/.config/shop`, `shop.service`, `shop-provisioner.service`);
`--apps` replaces the installed definitions on every run. `user-pg.sh` writes the two database URLs to
`~/.config/NAME/db.env`; copy them into `sotun.env` and `provisioner.env`. Back up
`~/.local/share/NAME/dumps`, `~/.local/share/NAME/data` and `~/.config/NAME`, never the cluster folder.

`packaging/user-tailnet.sh install | login HOST | serve PORT` gives a private HTTPS address through
Tailscale without root; the server keeps listening on 127.0.0.1.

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
server. Before `exec sotun serve` it removes `SOTUN_OWNER_*` from the environment, so the web server
process never sees the owner credential. `entrypoint.sh provisioner` (same image, same variables)
runs `sotun provisioner` instead and keeps them. Any other first argument goes to the CLI:
`podman run --rm localhost/sotun doctor`. Test the entrypoint with `sh packaging/tests/entrypoint_env.sh`.

### Compose

```bash
cp packaging/.env.example packaging/.env        # set the three passwords: openssl rand -hex 24
podman compose -f packaging/compose.yaml up -d --build      # or: docker compose -f ...
podman compose -f packaging/compose.yaml exec sotun sotun doctor
```

The stack has Postgres 16 (no published port), Sotun on `127.0.0.1:8700` and a `provisioner`
service from the same image (no ports, starts once Sotun is healthy). The Sotun container
runs with a read-only root file system, a tmpfs `/tmp`, all capabilities dropped and
`no-new-privileges`. To use your own apps instead of the reference ones, uncomment the bind mount
`../apps:/app/apps:ro,z` on the `sotun` service and on the `provisioner` service: both must see the
same apps, or the provisioner builds schemas the server does not accept and requests keep
answering 503.

### Pod from Kubernetes YAML

```bash
$EDITOR packaging/kube.yaml      # replace the three CHANGE_ME values, each with its own `openssl rand -hex 24`
podman kube play packaging/kube.yaml
podman kube down packaging/kube.yaml            # stop it; volumes are kept
```

`packaging/kube.yaml` holds a Secret, a ConfigMap with the role-creation script, two volume claims
(`sotun-pgdata` 10 Gi, `sotun-data` 5 Gi) and one Pod with a `postgres:16`, a `sotun` and a `provisioner` container
sharing localhost. It publishes 8700 on 127.0.0.1 only. The image `localhost/sotun:latest` must exist
(`imagePullPolicy: Never`); on a real cluster push the image to a registry and change that field.
The three CHANGE_ME values (`postgres-password`, `owner-password`, `app-password`) must be three
different secrets; do not put the file with real values into version control.

## 5. Configuration

| Variable | Default | Meaning |
|---|---|---|
| `SOTUN_DATABASE_URL` | none | Runtime URL, role `sotun_app`. Required. |
| `SOTUN_OWNER_DATABASE_URL` | none | DDL URL, role `sotun_owner`. Used by `migrate` and `provisioner`. `serve` ignores it (see below). |
| `SOTUN_SERVE_WITH_OWNER` | off | `1`: let `serve` keep the owner URL and provision in process. Development only; the server refuses it when `SOTUN_ENV=prod`. |
| `SOTUN_BIND` | `127.0.0.1:8700` | Address and port to listen on. |
| `SOTUN_ENV` | `dev` | `prod` makes the session cookie `Secure`. The cookie is also `Secure` whenever `SOTUN_PUBLIC_URL` starts with `https://`, whatever `SOTUN_ENV` says. |
| `SOTUN_PUBLIC_URL` | none | The URL users open. Used in invite and notification links and in the MCP origin check. |
| `SOTUN_DATA_DIR` | `./data` | Files the engine writes. |
| `SOTUN_APPS_DIR` | `./apps` | Where app folders are read from. |
| `SOTUN_DB_POOL_MAX` | `20` | Maximum database connections in the pool. |
| `SOTUN_TRUST_PROXY` | off | `1`, `true`, `yes` or `on`: take the client address for rate limits from the rightmost valid `X-Forwarded-For` entry (the one your proxy appended). Set it only behind a proxy you control. |
| `SOTUN_MAX_TENANTS_PER_USER` | `10` | Most workspaces one user can create. |
| `SOTUN_REQUEST_TIMEOUT_SECS` | `60` | A request that takes longer is answered with `408`. |
| `SOTUN_BODY_LIMIT_BYTES` | `8388608` | Largest request body (8 MiB). A larger body is a `400 request.invalid_json`, not a 413. |
| `SOTUN_WASM_BACKEND` | `interpreter` | How WASM plugins run: `interpreter` (works under `MemoryDenyWriteExecute`) or `native` (JIT, faster, needs that line removed). Anything else stops the start. |
| `SOTUN_BODY_LIMIT_BYTES` | `8388608` | Largest request body (8 MiB; a base64 upload through `/cap` or MCP is about a third bigger than the file, so raise this to about 1.4 times `SOTUN_FILES_MAX_BYTES` if those doors must take full-size files). A larger body is a `400 request.invalid_json`, not a 413. |
| `SOTUN_FILES_BACKEND` | `local` | `local` (disk) or `s3` (any S3-compatible store, path-style). |
| `SOTUN_FILES_DIR` | `<SOTUN_DATA_DIR>/files` | Folder of the local backend; back it up with the database. |
| `SOTUN_FILES_MAX_BYTES` | `10485760` | Largest upload of a type other than audio or video (10 MiB); larger is `413 file.too_large`. The raw files route streams and ignores `SOTUN_BODY_LIMIT_BYTES` and the request timeout (it gives up after 60 s without data). A reverse proxy in front needs its own body limit raised. |
| `SOTUN_FILES_MAX_MEDIA_BYTES` | `209715200` | Largest `audio/*` or `video/*` upload (200 MiB). With the S3 backend an upload is first written to the system temp folder. |
| `SOTUN_FILES_ALLOWED_TYPES` | images, pdf, text, csv, json, zip, Office | Comma list of media types; `image/*` works. Anything else is `415 file.type_not_allowed`. |
| `SOTUN_FILES_S3_ENDPOINT`, `_BUCKET`, `_ACCESS_KEY`, `_SECRET_KEY` | none | Required with `SOTUN_FILES_BACKEND=s3`; `_REGION` (default `us-east-1`) and `_PREFIX` are optional. |
| `SOTUN_SMTP_URL`, `SOTUN_SMTP_FROM` | off | Set both to turn on the `email` notification channel. `smtps://user:pass@host:465` or `smtp://host:587?tls=required`. |
| `SOTUN_WEBHOOK_URL`, `SOTUN_WEBHOOK_SECRET` | off | Set both to turn on the `webhook` channel. https only (http for localhost); the secret needs 16+ characters and signs every body. |
| `RUST_LOG` | `info` | Log filter, for example `info,sqlx=warn,tower_http=info`. |

Development with a single `.env`: it may hold both URLs, but `sotun serve` drops the owner URL, so a
new workspace is prepared by a second terminal running `sotun provisioner` (or `sotun migrate`
once). To keep the old one-process behaviour while developing, start the server with
`SOTUN_SERVE_WITH_OWNER=1`.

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
