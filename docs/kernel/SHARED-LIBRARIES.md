# Shared libraries (harvested from apps)

Small, dependency-light pieces that any app or module can use. They are not part of the kernel ABI.

| Library | Where | What |
|---|---|---|
| `sotun-money` | `crates/sotun-money` | `Mode`, `div_round`, `round_decimal`, `div_round_decimal`, `allocate` (largest remainder) on integer minor units |
| `@sotun/kit` | `js/kit` | headless front-end helpers, see `js/kit/README.md` |

Rules: no app vocabulary, no styling, tests next to the code, one copy (apps depend on it and delete
their own).
