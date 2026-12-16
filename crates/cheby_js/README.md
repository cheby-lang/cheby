# cheby_js

The JavaScript backend: it turns MIR into ES modules that run on the JS runtime in [`runtime-js/`](../../runtime-js/). [`docs/plan/js-backend.md`](../../docs/plan/js-backend.md) is the contract between its parts, the runtime and the driver.

## Place in the pipeline

`cheby_js` depends on `cheby_mir`, the single mid-level IR that feeds every backend (D-019). Only `cheby_driver` depends on it: the driver lowers the modules for `js`, caches the records, evaluates constants and writes the files. The JS kernels of the standard library are next to its Cheby sources, as `.mjs` files in `std/` (D-274, D-484).

## Modules

| Module    | Contents                                                                                                                 |
| --------- | ------------------------------------------------------------------------------------------------------------------------ |
| `emit`    | One MIR unit to one JS record: control flow, values, arithmetic, counts of handles, unwinding                            |
| `record`  | The record: the text of each item with open places, its positions and its summary, and the bytes of the cache (D-2288)   |
| `values`  | Evaluated constants as JS text (D-2284)                                                                                  |
| `link`    | The whole program: what is reached, which functions wait (D-2281), which tail calls bounce (D-2294), and the files' text |
| `foreign` | Hand-written JS files: their imports, the rewriting of `cheby:ffi` and the module forms a bundle takes (D-2256, D-2258)  |
| `bundle`  | `--bundle` and `--minify`: joins the files into one module and drops what nothing reaches, over `oxc` (D-2256, D-2298)   |
| `names`   | The names of generated items and of a package's directory                                                                |
| `ast`     | The small JS syntax tree that `emit` builds, and `print`, which writes it                                                |

## Tests

The unit tests are next to the code. What the output does is tested from outside: the `@js` trials of the conformance and UI harnesses, `crates/cheby_cli/tests/js_*.rs` and std's tests under `cargo xtask test-std --target js`.

## Read more

- [ADR-0048](../../docs/adr/0048-js-suspension-analysis-at-link-time.md) and [ADR-0096](../../docs/adr/0096-two-variants-for-the-suspension-analysis.md), the suspension analysis.
- [ADR-0092](../../docs/adr/0092-the-bundle-joins-limited-module-forms.md), the bundle.
- [`crates/README.md`](../README.md) for the whole crate graph.
