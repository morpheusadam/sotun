# Rules for module authors (K2a, microservice design)

Source: Sam Newman, *Building Microservices*. A Sotun module is a small service that runs in-process
(wasm), as a sandboxed process, or later in a container. These rules keep it replaceable.

## 1. Bounded context
- A module owns its data: its own `data/` folder (`SOTUN_HOME/<module>/data`). It cannot reach the
  database or another module's files. One owner per piece of data, no shared tables.
- Another module's data is reached only through its capabilities (`owner.aggregate.verb`).
- A capability id never changes meaning. New behaviour = new id; old ids live 2 majors (deprecation).

## 2. Contracts
- The contract is the capability schema plus ABI `sotun:module/v1`. Callers rely only on what the
  schema promises.
- Tolerant reader: callers ignore fields they do not know; modules may add fields in a minor version
  and never remove or retype one without a major version.
- Consumer-driven tests: the caller writes down the fields it needs (see
  `crates/sotun-supervisor/tests/contracts.rs`); a module change that breaks them fails the gate.
- Error codes: a module answers `ok:false` with its own code; the kernel always surfaces it as
  `module.error`, so a module cannot imitate kernel or auth errors.

## 3. Resilience (built, `sotun-supervisor::resilience`)
| Pattern | What the kernel does for every module |
|---|---|
| Timeout | `resources.call_timeout_ms` (default 30 s, max 10 min) on each call |
| Bulkhead | at most 32 calls in flight per module; the 33rd gets 503 `module.busy` |
| Circuit breaker | 5 transport failures in a row open it; calls fail fast with 503 `module.unavailable` + `retry_after`; after 10 s one probe goes through, success closes it |
| Retry + jitter | only for idempotent capabilities (`kind: query` or `idempotent: true`): 2 retries, 50 ms x 2^n plus jitter. Commands are never retried: make them idempotent with a client key if you need that |
- A module answering `ok:false` is alive and never trips the breaker. A crash, silence or timeout does.
- K3 (supervisor) restarts crashed modules by the manifest `restart` policy and reads the same breaker.

## 4. Observability
- Correlation id: the request id of the door (HTTP/CLI/MCP) is sent to the module in `ctx.correlation_id`
  (and `ctx.request_id`). Put it in every log line and every call you make onward.
- Logs: structured `{t:"log", level, msg}` messages; the kernel tags them with the module (journal in K9).
- Health: `Loader::health()` returns `{mid, name, state, breaker, in_flight, ready}` per module.
  `ready` = running and breaker not open. Wire it to `/healthz` style endpoints in K9.
- Metrics: `ModuleStats` (calls, restarts, cpu, rss); more arrive with K5 and K9.

## 5. Deploy story
- Default: one binary, modules loaded in the same host (cheapest). Wasm tier runs in-process,
  process tier runs as child processes.
- Split: a module can move to another tier or host without a code change in its callers, because
  callers only know capability ids.
- Config: environment variables (`SOTUN_HOME`, per-module config under `/modules/<mid>/config`);
  no module reads a config file outside its own folder.
