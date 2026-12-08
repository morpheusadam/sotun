# Sotun documentation

English first; the same set in Persian is in [`fa/`](fa/README.md).

## Start here

| Document | Read it to |
|---|---|
| [getting-started.md](getting-started.md) | Build, set up a database, run the server, make a first call. |
| [writing-an-app.md](writing-an-app.md) | Build a small library app from scratch, step by step. |
| [usage.md](usage.md) | Call Sotun over REST, MCP and the command line. |
| [AI-AGENTS.md](AI-AGENTS.md) | Let an AI agent create and evolve apps through MCP: draft, dry-run, apply, with a prompt template. |

## Reference

| Document | Content |
|---|---|
| [definition-reference.md](definition-reference.md) | Every YAML key: models, fields, views, workflows, reports, notifications, jobs, policies. |
| [api.md](api.md) | REST shapes, filters, pagination, errors, versions. |
| [doors.md](doors.md) | The three doors (HTTP, MCP, CLI) and how capabilities map onto them. |
| [plugins.md](plugins.md) | WASM plugins: sandboxed before/after hooks, the ABI, limits. |
| [hooks.md](hooks.md) | Extending the engine: plugins, capabilities, event handlers, extension points. |
| [architecture.md](architecture.md) | Crate layers, request flow, tenancy. |

## Running it

| Document | Content |
|---|---|
| [deployment.md](deployment.md) | systemd, container, compose, pod, configuration, TLS, backups. |
| [security.md](security.md) | Roles, row-level security, tokens, CSRF, audit, hardening, known gaps. |
| [performance.md](performance.md) | Load-check numbers and tuning. |
| [faq.md](faq.md) | Common questions and errors. |

## Project

| Document | Content |
|---|---|
| [VISION.md](VISION.md), [ROADMAP.md](ROADMAP.md) | Where it is going. |
| [STATUS.md](STATUS.md), [DECISIONS.md](DECISIONS.md) | What is done, and why each choice was made. |
| [framework-rules.md](framework-rules.md), [agent-guide.md](agent-guide.md) | Rules for contributors and for AI agents working on the code. |
| [apps/](apps/) | Notes on the reference apps (crm, accounting, portal). |
| [migration-path.md](migration-path.md), [migrating-sarbast-and-portal.md](migrating-sarbast-and-portal.md) | Moving existing apps onto Sotun. |
