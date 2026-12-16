//! Hostile modules: whatever a guest does, a call must end in an ordinary `Failure` (or a normal
//! result), never a panic, a hang or an unbounded allocation.

use std::time::{Duration, Instant};

use serde_json::{Map, json};
use sotun_wasm::{Backend, Failure, HookInput, Limits, Runtime};

fn input() -> HookInput {
    HookInput {
        context: json!({}),
        record: Map::new(),
        writable: Some(vec!["note".into()]),
        readable_models: vec![],
        reader: None,
    }
}

async fn run(wat: &str, entry: &str, limits: &Limits) -> Result<sotun_wasm::HookOutput, Failure> {
    let rt = Runtime::new(Backend::Interpreter).expect("runtime");
    let p = rt.compile(wat.as_bytes(), &[entry]).expect("compile");
    p.call(entry, limits, input()).await
}

#[tokio::test]
async fn endless_recursion_is_a_trap_not_a_crash() {
    let wat = r#"(module (memory (export "memory") 1)
        (func $f (result i32) (call $f))
        (func (export "go") (result i32) (call $f)))"#;
    let l = Limits {
        fuel: 1_000_000_000,
        timeout: Duration::from_secs(5),
        ..Limits::default()
    };
    let e = run(wat, "go", &l).await.unwrap_err();
    assert!(
        matches!(e, Failure::Trap(_) | Failure::OutOfFuel),
        "stack overflow must be a trap: {e:?}"
    );
}

#[tokio::test]
async fn a_start_function_is_metered_too() {
    let wat = r#"(module (memory (export "memory") 1)
        (func $s (loop $l (br $l)))
        (start $s)
        (func (export "go") (result i32) (i32.const 0)))"#;
    let l = Limits {
        fuel: 300_000,
        // Debug builds of wasmtime are slow; the fuel limit, not the wall clock, must decide here.
        timeout: std::time::Duration::from_secs(20),
        ..Limits::default()
    };
    assert_eq!(run(wat, "go", &l).await.unwrap_err(), Failure::OutOfFuel);
}

#[tokio::test]
async fn a_module_that_starts_above_the_memory_cap_fails_cleanly() {
    // 100 pages = 6.4 MB against a 1 MiB cap
    let wat = r#"(module (memory (export "memory") 100)
        (func (export "go") (result i32) (i32.const 0)))"#;
    let l = Limits {
        memory_bytes: 1024 * 1024,
        ..Limits::default()
    };
    assert!(matches!(
        run(wat, "go", &l).await.unwrap_err(),
        Failure::Trap(_)
    ));
}

#[tokio::test]
async fn tables_are_capped() {
    let big = r#"(module (memory (export "memory") 1)
        (table 1000000 funcref)
        (func (export "go") (result i32) (i32.const 0)))"#;
    assert!(matches!(
        run(big, "go", &Limits::default()).await.unwrap_err(),
        Failure::Trap(_)
    ));
    let grow = r#"(module (memory (export "memory") 1)
        (table $t 1 funcref)
        (func (export "go") (result i32)
          (loop $l (drop (table.grow $t (ref.null func) (i32.const 1000))) (br $l))
          (i32.const 0)))"#;
    let e = run(grow, "go", &Limits::default()).await.unwrap_err();
    assert!(matches!(e, Failure::Trap(_) | Failure::OutOfFuel), "{e:?}");
}

#[tokio::test]
async fn a_host_call_flood_stays_inside_the_budgets() {
    // 20 000 calls of `error`: the guest may raise at most 16, the rest are refused, and the
    // whole call is bounded by fuel and time
    let wat = r#"(module
        (import "sotun" "error" (func $err (param i32 i32 i32 i32 i32 i32) (result i32)))
        (memory (export "memory") 1)
        (data (i32.const 0) "note")
        (data (i32.const 8) "bad_thing")
        (data (i32.const 24) "msg")
        (func (export "go") (result i32) (local $i i32)
          (loop $l
            (drop (call $err (i32.const 0) (i32.const 4) (i32.const 8) (i32.const 9) (i32.const 24) (i32.const 3)))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br_if $l (i32.lt_u (local.get $i) (i32.const 20000))))
          (i32.const 0)))"#;
    let l = Limits {
        fuel: 100_000_000,
        timeout: Duration::from_secs(5),
        ..Limits::default()
    };
    let t = Instant::now();
    let out = run(wat, "go", &l).await.expect("runs");
    assert_eq!(out.errors.len(), sotun_wasm::MAX_ERRORS);
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_hostile_pointer_length_pair_never_panics() {
    // every host function with i32::MIN, -1, i32::MAX and an overflowing ptr + len
    let wat = r#"(module
        (import "sotun" "get_field" (func $get (param i32 i32 i32 i32) (result i32)))
        (import "sotun" "set_field" (func $set (param i32 i32 i32 i32) (result i32)))
        (import "sotun" "read_record" (func $read (param i32 i32 i32 i32 i32 i32) (result i32)))
        (import "sotun" "error" (func $err (param i32 i32 i32 i32 i32 i32) (result i32)))
        (import "sotun" "context" (func $ctx (param i32 i32) (result i32)))
        (memory (export "memory") 1)
        (func (export "go") (result i32)
          (drop (call $get (i32.const -1) (i32.const 4) (i32.const 0) (i32.const 4)))
          (drop (call $get (i32.const 0) (i32.const 2147483647) (i32.const 0) (i32.const 4)))
          (drop (call $get (i32.const 65535) (i32.const 2147483647) (i32.const 0) (i32.const 4)))
          (drop (call $get (i32.const 0) (i32.const 0) (i32.const -5) (i32.const 2147483647)))
          (drop (call $set (i32.const 0) (i32.const 4) (i32.const 2147483647) (i32.const 2147483647)))
          (drop (call $set (i32.const -2147483648) (i32.const 4) (i32.const 0) (i32.const 1)))
          (drop (call $read (i32.const -1) (i32.const -1) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)))
          (drop (call $err (i32.const 0) (i32.const -1) (i32.const 0) (i32.const 1) (i32.const 0) (i32.const 1)))
          (drop (call $err (i32.const 65535) (i32.const 65535) (i32.const 0) (i32.const 1) (i32.const 0) (i32.const 1)))
          (drop (call $ctx (i32.const -1) (i32.const 100)))
          (drop (call $ctx (i32.const 65535) (i32.const 2147483647)))
          (i32.const 0)))"#;
    let out = run(wat, "go", &Limits::default()).await.expect("no trap");
    assert_eq!(out.status, 0);
    assert!(out.patch.is_empty());
    assert!(out.errors.is_empty());
}
