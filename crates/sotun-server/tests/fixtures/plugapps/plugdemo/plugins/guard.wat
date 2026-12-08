;; Example plugin for the tests (ABI v1, see docs/plugins.md). Text format: the loader accepts it
;; next to compiled .wasm files.
(module
  (import "sotun" "get_field"   (func $get  (param i32 i32 i32 i32) (result i32)))
  (import "sotun" "set_field"   (func $set  (param i32 i32 i32 i32) (result i32)))
  (import "sotun" "read_record" (func $read (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "sotun" "error"       (func $err  (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "sotun" "context"     (func $ctx  (param i32 i32) (result i32)))
  (memory (export "memory") 1 20)
  (data (i32.const 0)   "name")
  (data (i32.const 8)   "code")
  (data (i32.const 16)  "\"AUTO\"")
  (data (i32.const 32)  "plugin.bad_name")
  (data (i32.const 64)  "qty")
  (data (i32.const 72)  "note")
  (data (i32.const 80)  "\"touched\"")
  (data (i32.const 96)  "probe")
  (data (i32.const 112) "target")
  (data (i32.const 120) "\"read ok\"")
  (data (i32.const 136) "plugin.not_found")
  (data (i32.const 160) "plugin.denied")
  (data (i32.const 176) "plugin.keep")
  (data (i32.const 192) "kept by the plugin")
  (data (i32.const 216) "plugin.no_restore")
  (data (i32.const 240) "plugin.empty_qty")
  (data (i32.const 264) "\"finished\"")
  (data (i32.const 280) "meta")
  (data (i32.const 296) "restore is not allowed")

  ;; refuse the name "bad"; give a new item the code "AUTO"
  (func (export "on_create") (result i32)
    (local $n i32)
    (local.set $n (call $get (i32.const 0) (i32.const 4) (i32.const 1024) (i32.const 64)))
    (if (i32.and (i32.eq (local.get $n) (i32.const 5))
          (i32.and (i32.eq (i32.load8_u (i32.const 1025)) (i32.const 98))
            (i32.and (i32.eq (i32.load8_u (i32.const 1026)) (i32.const 97))
                     (i32.eq (i32.load8_u (i32.const 1027)) (i32.const 100)))))
      (then
        (drop (call $err (i32.const 0) (i32.const 4) (i32.const 32) (i32.const 15) (i32.const 0) (i32.const 0)))
        (return (i32.const 1))))
    (if (i32.eq (call $get (i32.const 8) (i32.const 4) (i32.const 1024) (i32.const 64)) (i32.const -1))
      (then (drop (call $set (i32.const 8) (i32.const 4) (i32.const 16) (i32.const 6)))))
    (i32.const 0))

  ;; no `probe`: note = "touched". With `probe` (a model name) and `target` (a record id): read
  ;; that record; found -> note = "read ok", denied / missing -> an error on `target`.
  (func (export "on_update") (result i32)
    (local $m i32) (local $t i32) (local $r i32)
    (local.set $m (call $get (i32.const 96) (i32.const 5) (i32.const 1100) (i32.const 64)))
    (if (i32.or (i32.lt_s (local.get $m) (i32.const 3)) (i32.ne (i32.load8_u (i32.const 1100)) (i32.const 34)))
      (then
        (drop (call $set (i32.const 72) (i32.const 4) (i32.const 80) (i32.const 9)))
        (return (i32.const 0))))
    (local.set $t (call $get (i32.const 112) (i32.const 6) (i32.const 1200) (i32.const 64)))
    (if (i32.or (i32.lt_s (local.get $t) (i32.const 3)) (i32.ne (i32.load8_u (i32.const 1200)) (i32.const 34))) (then (return (i32.const 0))))
    (local.set $r (call $read
      (i32.const 1101) (i32.sub (local.get $m) (i32.const 2))
      (i32.const 1201) (i32.sub (local.get $t) (i32.const 2))
      (i32.const 2048) (i32.const 4096)))
    (if (i32.ge_s (local.get $r) (i32.const 0))
      (then
        (drop (call $set (i32.const 72) (i32.const 4) (i32.const 120) (i32.const 9)))
        (return (i32.const 0))))
    (if (i32.eq (local.get $r) (i32.const -2))
      (then
        (drop (call $err (i32.const 112) (i32.const 6) (i32.const 160) (i32.const 13) (i32.const 0) (i32.const 0)))
        (return (i32.const 1))))
    (drop (call $err (i32.const 112) (i32.const 6) (i32.const 136) (i32.const 16) (i32.const 0) (i32.const 0)))
    (i32.const 1))

  ;; an item called "keep" cannot be deleted (the message comes from the guest, not the catalogue)
  (func (export "on_delete") (result i32)
    (if (i32.and (i32.eq (call $get (i32.const 0) (i32.const 4) (i32.const 1024) (i32.const 64)) (i32.const 6))
          (i32.and (i32.eq (i32.load8_u (i32.const 1025)) (i32.const 107))
                   (i32.eq (i32.load8_u (i32.const 1026)) (i32.const 101))))
      (then
        (drop (call $err (i32.const 0) (i32.const 4) (i32.const 176) (i32.const 11) (i32.const 192) (i32.const 18)))
        (return (i32.const 1))))
    (i32.const 0))

  ;; restoring is never allowed
  (func (export "on_restore") (result i32)
    (drop (call $err (i32.const 0) (i32.const 4) (i32.const 216) (i32.const 17) (i32.const 296) (i32.const 22)))
    (i32.const 1))

  ;; finish needs a quantity above zero; the note records it
  (func (export "on_finish") (result i32)
    (local $n i32)
    (local.set $n (call $get (i32.const 64) (i32.const 3) (i32.const 1024) (i32.const 64)))
    (if (i32.or (i32.lt_s (local.get $n) (i32.const 1))
          (i32.or (i32.eq (i32.load8_u (i32.const 1024)) (i32.const 48))
            (i32.or (i32.eq (i32.load8_u (i32.const 1024)) (i32.const 45))
                    (i32.eq (i32.load8_u (i32.const 1024)) (i32.const 110)))))
      (then
        (drop (call $err (i32.const 64) (i32.const 3) (i32.const 240) (i32.const 16) (i32.const 0) (i32.const 0)))
        (return (i32.const 1))))
    (drop (call $set (i32.const 72) (i32.const 4) (i32.const 264) (i32.const 10)))
    (i32.const 0))

  ;; store the hook context in `meta`
  (func (export "stamp") (result i32)
    (call $set (i32.const 280) (i32.const 4) (i32.const 1024)
      (call $ctx (i32.const 1024) (i32.const 1024))))

  (func (export "boom") (result i32) unreachable)
  (func (export "spin") (result i32) (loop $l (br $l)) (i32.const 0))
)
