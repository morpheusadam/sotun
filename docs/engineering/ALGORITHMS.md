# Algorithms and data structures pass (F4b, 2026-12-16)

Books used (ideas, not code): CLRS (hash tables, graphs), Sedgewick (string/trie matching), Weiss (hashing), Programming Pearls (back-of-envelope: measure the inner loop, count allocations), Hacker's Delight (branch-free tests).

| Hot path | Before | After | Bench | Idea |
|---|---|---|---|---|
| `sotun_authz::pattern_match` (called per rule x capability x request in `decide`) | O(s) time but 2 `Vec` allocations per call | O(s), zero allocations: two `split('.')` iterators walked in lock step | `crates/sotun-authz/benches/pattern.rs`: 1.54 s -> 0.96 s for 14M calls (1.6x) | Pearls: remove the allocation from the innermost loop; CLRS: single linear scan |
| `KernelBuilder::build` dependency check | Vec `contains` per dependency, O(P x D) | `HashSet`, O(P + D) | not benched (one-off at start-up) | CLRS ch. 11 hash tables |

## Reviewed, left unchanged (reason)
- Job kinds / handlers / timeouts: `HashMap<String, _>` already O(1); poll loop is DB-bound.
- Policy rule lists: linear `iter().any` over a handful of rules; a trie or bitset costs more than it saves below ~100 rules. Revisit if a tenant ships >100 rules (bench harness is ready).
- Router and MCP dispatch: DB/IO-bound, no measurable CPU hot spot; no change (a change without a >=20% gain is refused by the gate).
- Topological sort + cycle detection for plugin deps is not needed yet: plugins declare `depends_on` presence only (no ordering).

## Bench harness
criterion is not vendored offline, so benches are std-only (`harness = false`, `std::time::Instant`, `black_box`). Each bench first asserts old == new on a grid, then prints timings. Run: `cargo bench -p sotun-authz`.
