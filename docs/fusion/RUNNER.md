# Fusion runner (F4)

Detect a repository stack, build its environment in a sandbox folder, run commands there with limits.

## Commands
| Command | What it does |
|---|---|
| `sotun fusion detect <repo>` | Stacks at the repo root: python, node, php, go, docker; `supported` says whether this machine can run it |
| `sotun fusion prepare <repo>` | Copies the repo to `<db dir>/sandbox/<name>-<hash>/repo` (no `.git`, `node_modules`, `.venv`, symlinks) and builds the environment |
| `sotun fusion run <repo> [flags] -- <cmd> [args]` | Runs the command in that folder (prepares first when missing) |

Run flags: `--timeout <s>` (120), `--memory-mb <n>` (4096, 0 = none), `--net` (host network), `--fake-provider`, `--probe host:port/path` (needs `--net`).

## Environment build
- Python: `uv venv .venv`, `uv pip install -r requirements.txt`, test/dev requirement files one package at a time (a failing native build such as mysqlclient is recorded but does not fail the prepare), `uv pip install -e .` for pyproject/setup.py.
- Node: `pnpm install --ignore-scripts` (install scripts never run), then `pnpm run build` when package.json has a build script.
- PHP: marked unsupported when `php` is missing. Go and Docker: recorded only, never built or run.
- Installs run with network; every `run` does not.

## Limits of a run
- `prlimit --data --cpu`, `timeout -k 3`, and `unshare -rn` (user + empty network namespace: no interface but `lo`, TCP connect fails with "Network is unreachable").
- stdout and stderr are kept up to 64 KiB each (`truncated` flag).
- `PATH` starts with `.venv/bin` and `node_modules/.bin`; `HOME` is a sandbox folder.
- `--fake-provider` sets fake keys (OPENAI, ANTHROPIC, GOOGLE, GEMINI, XAI, OPENROUTER, ALPHA_VANTAGE, FINNHUB = `fake-local-key`) so LLM repos start without a paid service. Live deferred: no real key is ever used.
- `--probe`: after start, polls the URL, records status and head of the HTTP answer, then stops the command.

## fusion.db
Every prepare and run is a `run` row with a `metric` row (stage `prepare` or `run`, milliseconds, JSON note).

## Gate results (2026-12-12, Fedora)
- TradingAgents (node 22, pnpm): prepare 56 s; `node dist/cli/main.js --help` with `--fake-provider` exits 0 in 0.8 s, no network.
- django-hordak: prepare 41 s; `python manage.py check` exits 0 ("no issues"). Its tests need PostgreSQL (sqlite is rejected), so they are deferred.
- django-accounting: prepare fails honestly (pins django-select2 and an ipdb needing use_2to3): too old for Python 3.14; recorded, not patched.
