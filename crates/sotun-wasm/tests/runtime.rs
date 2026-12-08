//! Runtime tests: ABI v1, the sandbox limits and the host functions, driven with hand-written WAT
//! modules. Every test runs on the interpreter (the default); `native_backend_agrees` repeats the
//! main scenario on the JIT.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use sotun_wasm::{
    Backend, Error, Failure, HookInput, Limits, Plugin, ReadResult, RecordReader, Runtime, rc,
};

const DEMO: &str = r#"
(module
  (import "sotun" "get_field" (func $get (param i32 i32 i32 i32) (result i32)))
  (import "sotun" "set_field" (func $set (param i32 i32 i32 i32) (result i32)))
  (import "sotun" "read_record" (func $read (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "sotun" "error" (func $err (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "sotun" "context" (func $ctx (param i32 i32) (result i32)))
  (memory (export "memory") 1 20)
  (global $g (mut i32) (i32.const 0))
  (data (i32.const 0) "qty")
  (data (i32.const 8) "code")
  (data (i32.const 16) "\"AUTO\"")
  (data (i32.const 32) "negative_qty")
  (data (i32.const 48) "Quantity must not be negative")
  (data (i32.const 96) "order")
  (data (i32.const 112) "missing_order")
  (data (i32.const 128) "no such order")
  (data (i32.const 144) "secret")
  (data (i32.const 160) "{")
  (data (i32.const 176) "meta")

  ;; qty < 0 raises an error; a missing `code` defaults to "AUTO"
  (func (export "check_qty") (result i32)
    (if (i32.gt_s (call $get (i32.const 0) (i32.const 3) (i32.const 1024) (i32.const 64)) (i32.const 0))
      (then (if (i32.eq (i32.load8_u (i32.const 1024)) (i32.const 45))
        (then
          (drop (call $err (i32.const 0) (i32.const 3) (i32.const 32) (i32.const 12) (i32.const 48) (i32.const 29)))
          (return (i32.const 1))))))
    (if (i32.eq (call $get (i32.const 8) (i32.const 4) (i32.const 1024) (i32.const 64)) (i32.const -1))
      (then (drop (call $set (i32.const 8) (i32.const 4) (i32.const 16) (i32.const 6)))))
    (i32.const 0))

  ;; `order` holds a quoted uuid; the order record must exist
  (func (export "check_order") (result i32)
    (local $n i32) (local $r i32)
    (local.set $n (call $get (i32.const 96) (i32.const 5) (i32.const 1024) (i32.const 64)))
    (if (i32.lt_s (local.get $n) (i32.const 3)) (then (return (i32.const 0))))
    (local.set $r (call $read (i32.const 96) (i32.const 5) (i32.const 1025)
      (i32.sub (local.get $n) (i32.const 2)) (i32.const 2048) (i32.const 4096)))
    (if (i32.lt_s (local.get $r) (i32.const 0))
      (then
        (drop (call $err (i32.const 96) (i32.const 5) (i32.const 112) (i32.const 13) (i32.const 128) (i32.const 13)))
        (return (local.get $r))))
    (i32.const 0))

  ;; read the same order three times, return the last code
  (func (export "read_thrice") (result i32)
    (local $r i32) (local $i i32)
    (drop (call $get (i32.const 96) (i32.const 5) (i32.const 1024) (i32.const 64)))
    (loop $l
      (local.set $r (call $read (i32.const 96) (i32.const 5) (i32.const 1025) (i32.const 36) (i32.const 2048) (i32.const 4096)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $l (i32.lt_s (local.get $i) (i32.const 3))))
    (local.get $r))

  ;; put the context object into `meta`
  (func (export "stamp_ctx") (result i32)
    (call $set (i32.const 176) (i32.const 4) (i32.const 1024) (call $ctx (i32.const 1024) (i32.const 1024))))

  (func (export "write_secret") (result i32)
    (call $set (i32.const 144) (i32.const 6) (i32.const 16) (i32.const 6)))
  (func (export "write_bad_json") (result i32)
    (call $set (i32.const 8) (i32.const 4) (i32.const 160) (i32.const 1)))
  (func (export "write_code") (result i32)
    (call $set (i32.const 8) (i32.const 4) (i32.const 16) (i32.const 6)))
  (func (export "out_of_bounds") (result i32)
    (call $get (i32.const 70000) (i32.const 3) (i32.const 1024) (i32.const 64)))
  (func (export "small_buffer") (result i32)
    (call $get (i32.const 0) (i32.const 3) (i32.const 1024) (i32.const 1)))
  (func (export "boom") (result i32) unreachable)
  (func (export "spin") (result i32) (loop $l (br $l)) (i32.const 0))
  (func (export "grow") (result i32)
    (loop $l (drop (memory.grow (i32.const 1))) (br $l)) (i32.const 0))
  (func (export "bump") (result i32)
    (global.set $g (i32.add (global.get $g) (i32.const 1))) (global.get $g))
  (func (export "nonzero") (result i32) (i32.const 7))
  (func (export "takes_arg") (param i32) (result i32) (local.get 0))
)
"#;

const ENTRIES: [&str; 14] = [
    "check_qty",
    "check_order",
    "read_thrice",
    "stamp_ctx",
    "write_secret",
    "write_bad_json",
    "write_code",
    "out_of_bounds",
    "small_buffer",
    "boom",
    "spin",
    "grow",
    "bump",
    "nonzero",
];

fn rt() -> Runtime {
    Runtime::new(Backend::Interpreter).expect("runtime")
}

fn demo(rt: &Runtime) -> Plugin {
    rt.compile(DEMO.as_bytes(), &ENTRIES).expect("compile demo")
}

fn rec(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn input(record: Value, writable: &[&str]) -> HookInput {
    HookInput {
        context: json!({ "app": "demo", "model": "order", "op": "create" }),
        record: rec(record),
        writable: Some(writable.iter().map(|s| s.to_string()).collect()),
        readable_models: vec![],
        reader: None,
    }
}

struct Reader(HashMap<String, Value>);

impl RecordReader for Reader {
    fn read<'a>(&'a self, model: &'a str, id: &'a str) -> BoxFuture<'a, ReadResult> {
        Box::pin(async move {
            if id == "denied0-0000-0000-0000-000000000000" {
                return ReadResult::Denied;
            }
            match self.0.get(&format!("{model}/{id}")) {
                Some(v) => ReadResult::Found(v.clone()),
                None => ReadResult::NotFound,
            }
        })
    }
}

const OID: &str = "11111111-1111-1111-1111-111111111111";

fn with_reader(record: Value, models: &[&str]) -> HookInput {
    let mut i = input(record, &[]);
    i.readable_models = models.iter().map(|s| s.to_string()).collect();
    let mut m = HashMap::new();
    m.insert(format!("order/{OID}"), json!({ "id": OID, "title": "x" }));
    i.reader = Some(Arc::new(Reader(m)));
    i
}

#[tokio::test]
async fn before_hook_sets_a_default_field() {
    let p = demo(&rt());
    let out = p
        .call(
            "check_qty",
            &Limits::default(),
            input(json!({ "qty": 3 }), &["code"]),
        )
        .await
        .unwrap();
    assert_eq!(out.status, 0);
    assert!(!out.aborted());
    assert_eq!(out.patch.get("code"), Some(&json!("AUTO")));
    assert!(out.fuel_used > 0);
}

#[tokio::test]
async fn existing_field_is_left_alone() {
    let p = demo(&rt());
    let out = p
        .call(
            "check_qty",
            &Limits::default(),
            input(json!({ "qty": 3, "code": "X1" }), &["code"]),
        )
        .await
        .unwrap();
    assert!(out.patch.is_empty());
}

#[tokio::test]
async fn error_call_aborts_with_a_located_error() {
    let p = demo(&rt());
    let out = p
        .call(
            "check_qty",
            &Limits::default(),
            input(json!({ "qty": -4 }), &["code"]),
        )
        .await
        .unwrap();
    assert!(out.aborted());
    assert_eq!(out.status, 1);
    assert_eq!(out.errors.len(), 1);
    let e = &out.errors[0];
    assert_eq!(
        (e.field.as_str(), e.code.as_str(), e.message.as_str()),
        ("qty", "negative_qty", "Quantity must not be negative")
    );
    assert!(
        out.patch.is_empty(),
        "an aborted run sets nothing before the error"
    );
}

#[tokio::test]
async fn nonzero_status_alone_aborts() {
    let p = demo(&rt());
    let out = p
        .call("nonzero", &Limits::default(), input(json!({}), &[]))
        .await
        .unwrap();
    assert_eq!(out.status, 7);
    assert!(out.aborted() && out.errors.is_empty());
}

#[tokio::test]
async fn context_is_visible_to_the_guest() {
    let p = demo(&rt());
    let out = p
        .call("stamp_ctx", &Limits::default(), input(json!({}), &["meta"]))
        .await
        .unwrap();
    assert_eq!(out.status, 0);
    assert_eq!(
        out.patch.get("meta"),
        Some(&json!({ "app": "demo", "model": "order", "op": "create" }))
    );
}

#[tokio::test]
async fn read_record_finds_missing_and_denied() {
    let p = demo(&rt());
    let l = Limits::default();
    // found
    let out = p
        .call(
            "check_order",
            &l,
            with_reader(json!({ "order": OID }), &["order"]),
        )
        .await
        .unwrap();
    assert!(!out.aborted(), "{out:?}");
    // missing
    let none = "22222222-2222-2222-2222-222222222222";
    let out = p
        .call(
            "check_order",
            &l,
            with_reader(json!({ "order": none }), &["order"]),
        )
        .await
        .unwrap();
    assert_eq!(out.status, rc::MISSING);
    assert_eq!(out.errors[0].code, "missing_order");
    // denied by the reader
    let out = p
        .call(
            "check_order",
            &l,
            with_reader(
                json!({ "order": "denied0-0000-0000-0000-000000000000" }),
                &["order"],
            ),
        )
        .await
        .unwrap();
    assert_eq!(out.status, rc::DENIED);
    // model not listed in `reads`
    let out = p
        .call(
            "check_order",
            &l,
            with_reader(json!({ "order": OID }), &["customer"]),
        )
        .await
        .unwrap();
    assert_eq!(out.status, rc::DENIED);
    // no reader at all
    let out = p
        .call("check_order", &l, input(json!({ "order": OID }), &[]))
        .await
        .unwrap();
    assert_eq!(out.status, rc::DENIED);
}

#[tokio::test]
async fn read_budget_is_enforced() {
    let p = demo(&rt());
    let mut l = Limits {
        max_reads: 3,
        ..Limits::default()
    };
    let out = p
        .call(
            "read_thrice",
            &l,
            with_reader(json!({ "order": OID }), &["order"]),
        )
        .await
        .unwrap();
    assert!(out.status >= 0, "three reads fit the budget: {out:?}");
    l.max_reads = 2;
    let out = p
        .call(
            "read_thrice",
            &l,
            with_reader(json!({ "order": OID }), &["order"]),
        )
        .await
        .unwrap();
    assert_eq!(out.status, rc::LIMIT);
}

#[tokio::test]
async fn set_field_is_checked() {
    let p = demo(&rt());
    let l = Limits::default();
    let out = p
        .call("write_secret", &l, input(json!({}), &["code"]))
        .await
        .unwrap();
    assert_eq!(out.status, rc::DENIED, "field not in the writable list");
    assert!(out.patch.is_empty());
    let out = p
        .call(
            "write_code",
            &l,
            HookInput {
                writable: None,
                ..input(json!({}), &[])
            },
        )
        .await
        .unwrap();
    assert_eq!(out.status, rc::DENIED, "after hooks cannot write");
    let out = p
        .call("write_bad_json", &l, input(json!({}), &["code"]))
        .await
        .unwrap();
    assert_eq!(out.status, rc::BAD_JSON);
    let out = p
        .call("write_code", &l, input(json!({}), &["code"]))
        .await
        .unwrap();
    assert_eq!(out.status, 0);
}

#[tokio::test]
async fn bad_pointers_are_rejected_not_trapped() {
    let p = demo(&rt());
    let out = p
        .call(
            "out_of_bounds",
            &Limits::default(),
            input(json!({ "qty": 1 }), &[]),
        )
        .await
        .unwrap();
    assert_eq!(out.status, rc::BAD_ARGS);
}

#[tokio::test]
async fn small_buffer_returns_the_needed_length() {
    let p = demo(&rt());
    let out = p
        .call(
            "small_buffer",
            &Limits::default(),
            input(json!({ "qty": 12345 }), &[]),
        )
        .await
        .unwrap();
    assert_eq!(out.status, 5, "length of the JSON text `12345`");
}

#[tokio::test]
async fn a_trap_is_reported() {
    let p = demo(&rt());
    let e = p
        .call("boom", &Limits::default(), input(json!({}), &[]))
        .await
        .unwrap_err();
    assert!(matches!(e, Failure::Trap(_)), "{e:?}");
}

#[tokio::test]
async fn fuel_stops_an_endless_loop() {
    let p = demo(&rt());
    let l = Limits {
        fuel: 200_000,
        timeout: Duration::from_secs(5),
        ..Limits::default()
    };
    let e = p.call("spin", &l, input(json!({}), &[])).await.unwrap_err();
    assert_eq!(e, Failure::OutOfFuel);
}

#[tokio::test]
async fn the_timer_stops_a_loop_with_plenty_of_fuel() {
    let p = demo(&rt());
    let l = Limits {
        fuel: sotun_wasm::MAX_FUEL,
        timeout: Duration::from_millis(60),
        ..Limits::default()
    };
    let t = std::time::Instant::now();
    let e = p.call("spin", &l, input(json!({}), &[])).await.unwrap_err();
    assert_eq!(e, Failure::Timeout);
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "stopped promptly: {:?}",
        t.elapsed()
    );
}

#[tokio::test]
async fn memory_is_capped() {
    let p = demo(&rt());
    let l = Limits {
        memory_bytes: 512 * 1024,
        ..Limits::default()
    };
    let e = p.call("grow", &l, input(json!({}), &[])).await.unwrap_err();
    assert!(matches!(e, Failure::Trap(_)), "{e:?}");
}

#[tokio::test]
async fn every_call_gets_a_fresh_instance() {
    let p = demo(&rt());
    for _ in 0..3 {
        let out = p
            .call("bump", &Limits::default(), input(json!({}), &[]))
            .await
            .unwrap();
        assert_eq!(out.status, 1, "the global starts at 0 on every call");
    }
}

#[tokio::test]
async fn native_backend_agrees() {
    let rt = Runtime::new(Backend::Native).expect("jit runtime");
    let p = demo(&rt);
    let out = p
        .call(
            "check_qty",
            &Limits::default(),
            input(json!({ "qty": 3 }), &["code"]),
        )
        .await
        .unwrap();
    assert_eq!(out.patch.get("code"), Some(&json!("AUTO")));
    let l = Limits {
        fuel: 200_000,
        ..Limits::default()
    };
    assert_eq!(
        p.call("spin", &l, input(json!({}), &[])).await.unwrap_err(),
        Failure::OutOfFuel
    );
}

#[test]
fn load_time_checks() {
    let rt = rt();
    // not a module
    assert!(matches!(
        rt.compile(b"(module", &[]),
        Err(Error::Compile(_))
    ));
    // an import outside the host API
    let wasi = r#"(module (import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))
        (memory (export "memory") 1) (func (export "h") (result i32) i32.const 0))"#;
    assert!(matches!(
        rt.compile(wasi.as_bytes(), &["h"]),
        Err(Error::BadImport { .. })
    ));
    let unknown = r#"(module (import "sotun" "launch_missiles" (func))
        (memory (export "memory") 1) (func (export "h") (result i32) i32.const 0))"#;
    match rt.compile(unknown.as_bytes(), &["h"]) {
        Err(Error::BadImport { module, name }) => {
            assert_eq!(
                (module.as_str(), name.as_str()),
                ("sotun", "launch_missiles")
            )
        }
        other => panic!("expected BadImport, got {:?}", other.map(|_| ())),
    }
    // no memory
    let nomem = r#"(module (func (export "h") (result i32) i32.const 0))"#;
    assert!(matches!(
        rt.compile(nomem.as_bytes(), &["h"]),
        Err(Error::MissingExport(_))
    ));
    // entry missing
    assert!(matches!(
        rt.compile(DEMO.as_bytes(), &["nope"]),
        Err(Error::MissingExport(e)) if e == "nope"
    ));
    // entry with the wrong type
    assert!(matches!(
        rt.compile(DEMO.as_bytes(), &["takes_arg"]),
        Err(Error::BadExport(e)) if e == "takes_arg"
    ));
}

#[test]
fn backend_names() {
    assert_eq!("interpreter".parse::<Backend>(), Ok(Backend::Interpreter));
    assert_eq!("pulley".parse::<Backend>(), Ok(Backend::Interpreter));
    assert_eq!("JIT".parse::<Backend>(), Ok(Backend::Native));
    assert_eq!("".parse::<Backend>(), Ok(Backend::Interpreter));
    assert!("fast".parse::<Backend>().is_err());
}
