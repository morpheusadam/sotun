# WASM plugins

A WASM plugin is a small sandboxed program that an app ships next to its YAML. It runs **before or
after** a model write (`create`, `update`, `delete`, `restore`) or a **workflow transition**, can fill
in fields, can refuse the change with a located error, and can read other records. It can be written
in any language that compiles to WebAssembly (Rust, Zig, C, AssemblyScript, or the text format `.wat`).

Use it when a rule is too specific for a workflow guard or a computed field and you do not want to
rebuild the server. For new capabilities, schedulers and channels you still write a Rust plugin
(`hooks.md`).

## 1. Declare it

A plugin is `apps/<app>/plugins/<key>.yaml`, next to the module file it names:

```yaml
title: { en: Item guard, fa: نگهبان آیتم }
module: guard.wasm                # or guard.wat; a file in this app's plugins/ folder, max 8 MiB
abi: 1                            # the only version today
on_failure: abort                 # abort (default) | skip, see section 4
limits: { fuel: 5000000, timeout_ms: 100, memory_mb: 8, max_reads: 4 }   # all optional
reads: [product]                  # models of this app the guest may read with read_record
errors:                           # catalogue of the codes the guest may raise
  plugin.bad_name: { en: That name is not allowed, fa: این نام مجاز نیست }
hooks:
  - { model: item, on: create, phase: before, run: on_create, writes: [code] }
  - { model: item, on: update, phase: after,  run: on_update }
  - { model: item, on: finish, phase: before, run: on_finish }   # `finish` is a workflow transition
```

| Key | Meaning |
|---|---|
| `module` | Module file, `.wasm` (binary) or `.wat` (text). Read when the app loads and embedded; no path tricks (`..`, absolute paths) are accepted. |
| `reads` | Models the guest may read. Same app only. Empty means `read_record` always answers "denied". |
| `errors` | Error codes the guest may raise, with translations. A code must be `plugin.` plus lower-case letters, digits, `_` or `.` (at most 64 characters). |
| `hooks[].model` | A model of this app. |
| `hooks[].on` | `create`, `update`, `delete`, `restore` (only if the model has `archive: true`), or the key of a transition of a workflow on that model. A "custom action" is a workflow transition. |
| `hooks[].phase` | `before` (may set fields and refuse) or `after` (observe only). |
| `hooks[].run` | Name of the exported function. It must exist in the module. |
| `hooks[].writes` | Fields a `before` hook may set. Stored, non-computed fields only; not the workflow state field; not allowed on `delete`, `restore` or `after` hooks. |

Several hooks may share one module and one function name may serve several hooks. The same
model/event/phase/function listed twice is an error.

`sotun validate` (and `sotun serve` at start-up) checks all of this, **compiles every module** and
reports problems with exact paths, for example `plugin.module_invalid` at
`apps/shop/plugins/guard.yaml/module`. A plugin that does not compile stops the server from starting.

## 2. The ABI (version 1)

The module imports functions from the module name `sotun` and exports linear memory as `memory`.
Nothing else is available: no clock, files, network, randomness or environment. A module that
imports anything else is rejected when it loads. Every call gets a **fresh instance**, so no state
survives between calls.

Each hook is an exported function `() -> i32`. It returns `0` to carry on; any other value refuses
the change (if it raised errors they are returned, otherwise the answer is `422 plugin.rejected`).

All strings are UTF-8 in the module's memory, passed as `(pointer, length)`. A function that writes
output takes `(out_ptr, out_cap)` and returns the **full length** it wanted to write, like
`snprintf`: if the result is larger than `out_cap`, only `out_cap` bytes were written and the
module can retry with a bigger buffer. A negative result is an error code:

| Code | Name | Meaning |
|---|---|---|
| -1 | MISSING | The field or record does not exist. |
| -2 | DENIED | Not allowed: field not in `writes`, model not in `reads`, or the caller may not read that record. |
| -3 | BAD_ARGS | A pointer or length is outside the module's memory, or a string is not UTF-8. |
| -4 | BAD_JSON | The value given to `set_field` is not valid JSON. |
| -5 | LIMIT | A per-call budget is used up: too many reads, too many errors, or a value over 64 KiB. |

The five imports (module `sotun`):

| Function | Signature | What it does |
|---|---|---|
| `get_field` | `(name_ptr, name_len, out_ptr, out_cap) -> i32` | Writes the field's value **as JSON text** (a string arrives with its quotes, a stored empty value as `null`). A field the record does not have returns -1. |
| `set_field` | `(name_ptr, name_len, val_ptr, val_len) -> i32` | Sets a field to the JSON text given. Only fields in the hook's `writes`, only in `before` hooks. Returns 0. |
| `read_record` | `(model_ptr, model_len, id_ptr, id_len, out_ptr, out_cap) -> i32` | Writes another record as a JSON object. See section 3. |
| `error` | `(field_ptr, field_len, code_ptr, code_len, msg_ptr, msg_len) -> i32` | Raises an error. `field` may be empty (the whole record). `msg` may be empty: the message then comes from the plugin's `errors:` catalogue. At most 16 errors per call. |
| `context` | `(out_ptr, out_cap) -> i32` | Writes the call context as JSON: `{abi, app, model, op, phase, plugin, id, tenant, user}`. `op` is the event (`create`, `update`, ..., or the transition key), `plugin` is `app.key`, `id` is `null` on create. |

### What a hook sees in `get_field`

| Event | Record |
|---|---|
| `create` | The input fields the caller sent. |
| `update` | The stored record with the patch already applied. |
| `delete`, `restore` | The stored record. |
| transition | The record as it will be saved by the transition. |

Hooks see the record **unmasked**: a field the current user may not read is still visible to the plugin.
A plugin runs with the authority of the app, not of the caller (except `read_record`, section 3), so
treat what it copies into other fields with the same care as any server code.

### Errors a hook raises

A refused write answers `422 validation.failed` with one field error per `error()` call:

* `path` is `/fields/<field>` when the field exists on the model, otherwise empty.
* `code` is the code given, prefixed with `plugin.` if it lacks that; a code that is not valid after
  that becomes `plugin.rejected`.
* `message` is the plugin's catalogue entry for the code (English in the API response), else the
  guest's own message (cut to 500 characters), else the code itself.

### A small example

This module refuses a `name` of `bad` on create. It is the same idea as the tested fixture
`crates/sotun-server/tests/fixtures/plugapps/plugdemo/plugins/guard.wat`.

```wat
(module
  (import "sotun" "get_field" (func $get (param i32 i32 i32 i32) (result i32)))
  (import "sotun" "error" (func $err (param i32 i32 i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0)  "name")
  (data (i32.const 16) "plugin.bad_name")
  (func (export "on_create") (result i32)
    ;; the JSON text of `name` lands at 64: five bytes, "bad" with its quotes
    (if (i32.and
          (i32.eq (call $get (i32.const 0) (i32.const 4) (i32.const 64) (i32.const 32)) (i32.const 5))
          (i32.and
            (i32.eq (i32.load8_u (i32.const 65)) (i32.const 98))    ;; b
            (i32.and
              (i32.eq (i32.load8_u (i32.const 66)) (i32.const 97))  ;; a
              (i32.eq (i32.load8_u (i32.const 67)) (i32.const 100))))) ;; d
      (then
        (drop (call $err (i32.const 0) (i32.const 4) (i32.const 16) (i32.const 15)
                         (i32.const 0) (i32.const 0)))
        (return (i32.const 1))))
    (i32.const 0)))
```

With `errors: { plugin.bad_name: { en: That name is not allowed } }` in the plugin YAML a create with
`{"name": "bad"}` answers `422` with code `plugin.bad_name` at `/fields/name`.

## 3. Reading other records

`read_record(model, id)` returns the stored record as JSON (the raw record, not masked). It works only
when **both** hold:

1. the model is in the plugin's `reads` list (same app), and
2. the person who made the write may read that record (`<app>.<model>.get`, with their role, tenant
   and row rules).

Otherwise it returns -2. A record that does not exist, or an `id` that is not a valid id, returns -1.
A plugin therefore never reads more than the caller could read through the API. One call may make at
most `max_reads` reads (default 8, ceiling 100).

## 4. Limits and failure

Every call gets a budget; the numbers come from `limits:` and are capped by the engine:

| Limit | Default | Ceiling | Effect when exceeded |
|---|---|---|---|
| `fuel` | 10,000,000 | 1,000,000,000 | The call traps (roughly one unit per instruction). |
| `timeout_ms` | 250 | 5,000 | The call is cut off. Waiting inside `read_record` counts. |
| `memory_mb` | 16 | 256 | Growing memory past it traps. |
| `max_reads` | 8 | 100 | Further `read_record` calls return -5. |

A trap, fuel exhaustion or timeout in a **before** hook refuses the write with
`500 plugin.failed` (`on_failure: abort`, the default, fail closed) or is logged and skipped
(`on_failure: skip`). **After** hooks run inline once the write is committed; whatever they do, the
response stays successful and a failure is only logged. Hooks of one event run in the order they are declared.

## 5. Backends and the systemd sandbox

By default modules run on wasmtime's **Pulley interpreter**: no machine code is generated, so the
shipped unit keeps `MemoryDenyWriteExecute=yes`. Set `SOTUN_WASM_BACKEND=native` to use the
Cranelift JIT, several times faster; then remove `MemoryDenyWriteExecute=yes` from the unit
(`deployment.md`). Any other value stops the server from starting.

## 6. Security model

* No ambient authority: the five imports are the whole surface.
* A hook may only set the fields it lists in `writes`; those writes bypass the caller's field write
  mask (that is the point: a plugin can fill a `readonly` field such as a computed code).
* A plugin cannot touch another app, another tenant or any column that is not a model field.
* CPU, wall time and memory are bounded per call; a plugin cannot starve the server.
* Plugin code is part of the app and is trusted like a workflow guard: ship only modules you built or
  reviewed. The sandbox limits what a bug can do; it does not make a hostile module harmless to the
  data it is allowed to see.

## 7. Not covered

* New capabilities (REST / MCP / CLI actions) defined by a plugin: only workflow transitions can carry hooks.
* Dry-run import does not run hooks; a real import does, row by row.
* Error messages in the API answer are English; the catalogue's other languages are kept for the UI.
