# Cheby implementation plan

Status: **draft**. This plan describes how the reference implementation of Cheby is built, from an empty Cargo workspace to v1. It follows the language specification in [`../spec/`](../spec/README.md) and the decision log in [`../decisions/LOG.md`](../decisions/LOG.md), and cites both rather than restating them. Plan-level decisions are logged as D-270 and later.

The plan is a living document. When a milestone starts, its file is refined into task-level detail. When it ends, its exit criteria are checked off and the file records what changed against the plan.

## Files

| File                                       | Contents                                                         |
| ------------------------------------------ | ---------------------------------------------------------------- |
| [architecture.md](architecture.md)         | Repository layout, crates, compiler pipeline, IRs, runtime shape |
| [testing.md](testing.md)                   | Example goldens, UI tests, benchmarks, determinism, fuzzing      |
| [stdlib.md](stdlib.md)                     | Standard-library workstream: spec and implementation by tier     |
| [m0-foundation.md](m0-foundation.md)       | M0: workspace, CI, harnesses, goldens, first stdlib specs        |
| [m1-core.md](m1-core.md)                   | M1: single-fiber core, JIT and REPL (task-level detail)          |
| [m2-runtime.md](m2-runtime.md)             | M2: Perceus, fibers, M:N scheduler, channels, unwinding          |
| [m3-aot-and-cache.md](m3-aot-and-cache.md) | M3: AOT output, linking, build cache, cached code, tier 3        |
| [m4-js.md](m4-js.md)                       | M4: JavaScript backend                                           |
| [m5-tooling.md](m5-tooling.md)             | M5: formatter, language server, docs, package manager            |
| [m6-v1.md](m6-v1.md)                       | M6: linker, platforms, debug info, features, the 1.0 candidate   |
| [m6-windows.md](m6-windows.md)             | M6 on Windows: where to start on the Windows host                |
| [m7-release.md](m7-release.md)             | M7: the proofs, `cheby verify`, the spec out of draft, 1.0       |

## Goals

1. A reference implementation of the whole spec, shipping as one `cheby` binary with every tool of [§13.1](../spec/13-tooling.md#131-the-cheby-command) (D-031).
2. The build order of D-099: the single-fiber core first, because the REPL gives the fastest feedback on the language design itself.
3. Compile speed from the first milestone: the locality rule (D-246) shapes the compiler's structure, and the budgets of D-247 and D-267 are measured in CI from M1.
4. The 37 examples in [`../examples/`](../examples/) become the end-to-end conformance suite, and every milestone is defined by which of them run.
5. Spec gaps found while implementing go back into the decision log, never into ad-hoc compiler behavior.

## Milestones

```
M0 foundation ─► M1 single-fiber core ─► M2 runtime ─► M3 AOT + cache ─► M4 JS ─► M6 candidate ─► M7 1.0
                     │                                                          ▲
                     └──────────── M5 tooling, grown alongside (D-099) ─────────┘
stdlib workstream: tier 1 before M1 ─► tier 2 before M2 ─► tier 3 before M3 / M4
```

| Milestone            | Delivers                                                                                                                                                                                            | Examples that must pass at exit                                                                      |
| -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| M0 Foundation        | Workspace, CI, test and bench harnesses, golden files for all examples, tier-1 stdlib specs                                                                                                         | none (harnesses run, examples are marked expected-fail)                                              |
| M1 Single-fiber core | Parser, resolver, type checker, MIR with naive RC, Cranelift JIT, runtime kernels, `cheby check`, `run`, `test`, `repl`                                                                             | 001-004, 006-008, 010, 012, 014-017, 021, 023-027, 029, 032 (011 if `std::json` is ready)            |
| M2 Runtime           | Perceus (borrowing, reuse), shared marking, fiber stacks, M:N scheduler, scopes, channels, selectors, unwinding, IO poller                                                                          | adds 005, 009, 013, 018, 019, 022, 028                                                               |
| M3 AOT and cache     | Object output, linking, DWARF line tables, foreign code from packages, interface artifacts on disk, global cache, cached code for `cheby run`, std compiled into the cache, tier-3 stdlib on native | all of the above through `cheby build --target native`, plus 020 and 031                             |
| M4 JS                | JS emitter, link-time suspension analysis, JS runtime, handle RC on JS, source maps                                                                                                                 | every example on Node with the same goldens as native                                                |
| M5 Tooling           | `cheby fmt`, `cheby lsp`, `cheby doc`, `cheby new/add/update/fetch`                                                                                                                                 | every example is a `cheby fmt` fixed point, doc examples run as tests, 030 passes (D-446)            |
| M6 Candidate         | Bundled lld, builds with nothing installed and for other platforms, Windows, full debug info, the release profile complete, contracts, capabilities, the `std::json` redesign, budgets enforced     | every example on every platform of D-074 and D-892, in both profiles, the same bytes from every host |
| M7 1.0               | The proofs about the Lean model, Kani, `cheby verify`, the spec out of draft, the 1.0 release                                                                                                       | the candidate's suite, on the tree that is released                                                  |

M5 is listed as a milestone so it has exit criteria, but its work starts as soon as M1's parser exists and runs in parallel with M2-M4 (D-099). [m5-tooling.md](m5-tooling.md) says which slice of it lands next to which milestone. The formatter core and `cheby new`, planned with M2, run beside M3, and the LSP core lands with M4 (D-1029).

## Workstreams across milestones

- **Standard library** ([stdlib.md](stdlib.md)): the stdlib spec in `docs/stdlib/` (D-204, D-220) is written tier by tier, each tier before the milestone that needs it (D-276). Data-structure kernels live in the runtime and combinators in Cheby (D-274).
- **Conformance** ([testing.md](testing.md)): goldens next to every example and `tests/ui/` for compile-time rules (D-275).
- **Performance**: the bench harness exists from M0, and the D-247/D-267 budgets are reported from M1 and enforced from M6, by a nightly job (D-2483).
- **Spec feedback**: every gap found while implementing becomes a decision-log entry, and the spec is updated before the implementation relies on the answer.

## Plan decisions

Logged in [`../decisions/LOG.md`](../decisions/LOG.md#2026-10-04-implementation-plan), D-284 onward in [M0 foundation](../decisions/LOG.md#2026-10-04-m0-foundation), D-418 onward in [Diagnostics](../decisions/LOG.md#2026-10-06-diagnostics), and the plan-level ones of [M1 syntax layer](../decisions/LOG.md#2026-10-07-m1-syntax-layer), [M1 vertical slice](../decisions/LOG.md#2026-10-07-m1-vertical-slice), [Open items](../decisions/LOG.md#2026-10-07-open-items), [M1 front end](../decisions/LOG.md#2026-10-10-m1-front-end), [M1 back-end plan](../decisions/LOG.md#2026-10-10-m1-back-end-plan), [M1 back end, wave 1](../decisions/LOG.md#2026-10-10-m1-back-end-wave-1), [M1 back end, wave 2](../decisions/LOG.md#2026-10-10-m1-back-end-wave-2), [M1 back end, wave 3](../decisions/LOG.md#2026-10-10-m1-back-end-wave-3), [M1 back end, wave 4](../decisions/LOG.md#2026-10-11-m1-back-end-wave-4), [M1 back end, wave 5](../decisions/LOG.md#2026-10-11-m1-back-end-wave-5), [M1 back end, wave 6](../decisions/LOG.md#2026-10-11-m1-back-end-wave-6), [M1 exit](../decisions/LOG.md#2026-10-11-m1-exit), [M2 design](../decisions/LOG.md#2026-10-11-m2-design), [M2 checkpoint 1](../decisions/LOG.md#2026-10-12-m2-checkpoint-1), [M2 checkpoint 2 plan](../decisions/LOG.md#2026-10-12-m2-checkpoint-2-plan), [M2 checkpoint 2](../decisions/LOG.md#2026-10-14-m2-checkpoint-2), [M2 checkpoint 3 plan](../decisions/LOG.md#2026-10-14-m2-checkpoint-3-plan), [M2 checkpoint 3](../decisions/LOG.md#2026-10-14-m2-checkpoint-3), [M2 checkpoint 4a](../decisions/LOG.md#2026-10-16-m2-checkpoint-4a), [M2 checkpoint 4b](../decisions/LOG.md#2026-10-16-m2-checkpoint-4b), [M2 H1 checkpoint](../decisions/LOG.md#2026-10-17-m2-h1-checkpoint) [M2 H1 checkpoint report](../decisions/LOG.md#2026-10-18-m2-h1-checkpoint-report), [Global allocator](../decisions/LOG.md#2026-10-18-global-allocator), [M3 design](../decisions/LOG.md#2026-10-21-m3-design), [Scoped context values](../decisions/LOG.md#2026-10-23-scoped-context-values), [Standard-library additions, part 1](../decisions/LOG.md#2026-10-23-standard-library-additions-part-1), [M3 CP1 review](../decisions/LOG.md#2026-10-24-m3-cp1-review), [M3 CP2 review](../decisions/LOG.md#2026-10-29-m3-cp2-review), [M3 wave 9](../decisions/LOG.md#2026-10-30-m3-wave-9) and [M3 wave 10](../decisions/LOG.md#2026-10-31-m3-wave-10):

| Decision  | Summary                                                                                                          |
| --------- | ---------------------------------------------------------------------------------------------------------------- |
| D-270     | The implementation is a Cargo workspace in this repository, next to `docs/`                                      |
| D-271     | The plan lives in `docs/plan/`, one file per milestone, with the full roadmap and M1 in task detail              |
| D-272     | Hand-written lexer and recursive-descent parser over a lossless CST, cross-checked with tree-sitter              |
| D-273     | MIR has explicit dup/drop from M1 (naive RC), and Perceus in M2 only optimizes it                                |
| D-274     | Collection and string kernels in the runtime (Rust and JS), combinators in Cheby, migrate later                  |
| D-275     | Golden files next to each example, plus `tests/ui/` for diagnostics and focused features                         |
| D-276     | The stdlib spec is a parallel workstream, each tier written before the milestone that needs it                   |
| D-277     | Pinned stable Rust (1.99, edition 2024), GitHub Actions with the full D-074 matrix on every PR                   |
| D-278     | Tagged integers: low bit 1 is a 63-bit integer, low bit 0 a pointer; larger `Int`s boxed                         |
| D-279     | 8-byte object header: 32-bit count (sign = shared), 8-bit scan count, 24-bit layout id                           |
| D-280     | Event-based parser feeding a flat, arena-allocated CST written for Cheby, not `rowan`                            |
| D-281     | Per-target hash behind one routine: SipHash-1-3 on native, a keyed 32-bit hash on JS                             |
| D-282     | New permanent `cheby check`; `cheby build` errors for a target until its backend exists                          |
| ~~D-283~~ | Superseded by D-712                                                                                              |
| D-284     | All 20 crates exist from M0 as skeletons, plus `bench/gen`, `tests/support` and `xtask`                          |
| D-285     | License holder is "The Cheby Project Developers"                                                                 |
| D-286     | `cheby` parses arguments with clap derive; program arguments of `cheby run` follow `--`                          |
| D-287     | Harnesses live under `tests/` but build as test targets of `cheby_cli`                                           |
| D-288     | `tests/milestone`: earlier milestones must pass, the current one is pending, later ones must fail                |
| D-289     | UI tests are single `.cheby` files with `// @key: value` headers and goldens beside them                         |
| D-290     | The tree-sitter cross-check uses the commit pinned in `tests/tree-sitter-cheby.rev`                              |
| D-291     | `bench/gen` is a deterministic library crate; CI checks its output until M1                                      |
| D-292     | Repository scripts are `cargo xtask` commands written in Rust                                                    |
| ~~D-293~~ | Superseded by D-423                                                                                              |
| D-418     | Diagnostics are rendered like rustc: header with code, location, snippet, notes and help                         |
| D-419     | Codes `E0001` and `W0001` onward, assigned in order, never reused                                                |
| D-420     | `cheby explain <code>`, with explanations in `docs/diagnostics/` embedded in the binary                          |
| D-421     | Locations are 1-based lines and code-point columns, paths package-relative with `/`                              |
| D-422     | Lint exemptions are local `#[expect(…, reason)]` on the smallest function or module                              |
| D-423     | Clippy `pedantic` and the no-panic lints are denied workspace-wide, `nursery` is not                             |
| D-441     | The parser bounds expression, pattern, type and block nesting with one counter, at 256 levels                    |
| D-442     | Codes `E0001` to `E0037` and `W0001` for the syntax layer; tool errors have no code                              |
| D-443     | Rendering details follow rustc; diagnostics are separated by an empty line, with no summary line                 |
| D-445     | `skip-run` examples are only checked, pending before their milestone; bless keeps the exit code                  |
| D-446     | Example 030 moves to M5, and examples with dependencies are checked from M5                                      |
| D-450     | `std` sources are embedded in the binary until M3 and shown as `std/<path>.cheby`                                |
| D-451     | Temporary E0038 for constructs M1 does not support yet, narrowed at M1 exit by D-480                             |
| D-453     | Hidden `ctx` first, uniform result word, one convention for unknown callees (ADR-0055)                           |
| D-454     | Static objects have count 0, nullary constructors are static, fixed layout ids 1-63                              |
| D-456     | Symbols `cb$<kind>$<path>$<item>`; slots identified by path and ABI signature                                    |
| D-457     | Each entry runs on its own stack and a panic parks it; 64 MiB root, 256 KiB headroom                             |
| D-458     | Debug toolchains fail with exit status 102 when objects are live at exit                                         |
| D-465     | `cheby_resolve` depends on `cheby_iface`; codegen reads only the runtime's `abi` module                          |
| D-466     | Codes `E0038` to `E0055` for resolution, types, `main` and native symbols                                        |
| D-467     | Diagnostics are colored on a terminal, with `--color` and `NO_COLOR`; goldens hold the plain text                |
| D-468     | A dependency file is shown as `<url>@<version>/<path>`, as in `github.com/x/y@1.2.0/src/a.cheby`                 |
| D-471     | A UI test may be a package directory with `cheby.toml` and `src/**`, its header in `src/main.cheby`              |
| D-472     | The conformance harness also runs each example's `cheby test`, pending until its milestone ends                  |
| D-475     | The JIT imports foreign symbols without a signature; the REPL checks E0054 over live definitions                 |
| D-476     | Spec examples of errors name no codes; each gets a UI test once its check exists                                 |
| D-477     | Examples that import tier-2 or tier-3 modules are checked from the milestone that ships them                     |
| D-478     | Until E6, `cheby check` does not evaluate constants, and `cheby run` gives E0038 at them                         |
| D-479     | Std `test` blocks live in `std/`; user builds skip them, and testing std runs them                               |
| D-480     | After M1, E0038 only for imports of unshipped std modules, and in the back end until it is done                  |
| D-483     | Std layout: the package-visible `std::json::tree`, and `std::string` above `std::bytes`                          |
| D-484     | Per-type numeric kernels, fixed `std::list` kernels, callbacks only in `map::upsert`, fixed names                |
| D-486     | Codes `E0057` to `E0074` and `W0002` to `W0013`; std modules staged until the checker handles them               |
| D-510     | The back end lowers only what `main` reaches and reports all its E0038s before compiling                         |
| D-519     | Operator, pipe, call, field and `use` chains count toward the nesting limit of D-441                             |
| D-520     | Generated code calls fixed `cheby_rt_` helpers for strings, lists, equality, boxing and `fmod`                   |
| D-521     | Each number type has one canonical uniform shape; `U64` above 2⁶² − 1 is boxed                                   |
| D-522     | A constructor's tag is its layout id minus that of its type's first constructor                                  |
| D-523     | Static dictionaries, descriptors and function values; the new symbol kind `dict`                                 |
| D-524     | Layout ids 9-12 for dictionaries, `dyn` values and descriptors; their object shapes                              |
| D-525     | A kernel may update a unique argument in place, `dup` it and return it                                           |
| D-526     | Kernels call Cheby closures through per-arity trampolines of the running entry                                   |
| D-542     | `cargo xtask test-std` tests std one module at a time                                                            |
| D-543     | UI tests take `.stdin` and `.args` files and the `@command` and `@flags` directives                              |
| D-544     | Strict harness runs with `CHEBY_MILESTONE` and `CHEBY_PENDING=require`; `CHEBY_RT_POISON=1`                      |
| D-545     | M1 is judged on Linux and macOS; Windows CI builds and runs unit tests only until M6                             |
| D-551     | `-j`/`--jobs`, and `cargo xtask check-determinism` across thread counts and paths                                |
| D-552     | Native case mapping and grapheme segmentation follow one Unicode version, checked by a test                      |
| D-553     | Correctly rounded math from a pure-Rust CORE-MATH port, verified against 200-bit references                      |
| D-554     | Bounds on foreign type parameters are checked by the front end; MIR reports no E0038 at M1 exit                  |
| D-555     | Where objects with the escaped scan count 255 keep their fields and their real count                             |
| D-556     | `cheby_rt_equal` takes the location of the `==` as a fourth argument, for the panic report                       |
| D-559     | A constructor hashes by its type key, SipHash of module path, `0xff` and name, and its tag                       |
| D-560     | Symbol kinds `tfn` for built-in tuple functions and `dynfwd` for `dyn` forwarders                                |
| D-561     | Statics, shims, tuple functions, forwarders and trampolines are defined once per JIT                             |
| D-562     | A raw constructor field fills its 8-byte slot, sign- or zero-extended by type                                    |
| D-563     | List roots, leaves and branches have layout ids 26-28; concatenation and in-place rules                          |
| D-564     | Live objects and bytes are counted per accounting domain, one per JIT                                            |
| D-565     | CLIF dumps ignore `CHEBY_RT_POISON` and always use the inline fast paths                                         |
| D-566     | A strict run requires only pending tests of the milestone in progress, not those of later ones                   |
| D-567     | Accepted values of the strict-run variables and the syntax of the allow file                                     |
| D-568     | The seven correctly rounded functions are written in Rust with double-double and Ziv's test                      |
| D-569     | A float literal is rounded once to each float type, and THIR holds both values                                   |
| D-572     | Closures inside a test are `cb$clo$test$<path>$<ordinal>$<n>`                                                    |
| D-573     | `std::io` kernels report kinds 0 to 3 and messages without Rust's `(os error N)` suffix                          |
| D-575     | `read_input_line` reads REPL lines, replacing invalid UTF-8; a read error ends the input                         |
| D-576     | UI tests feed `.stdin` byte for byte and read `.args` as text, one argument per line                             |
| D-577     | Which `std::string` kernels update a unique argument in place or return it unchanged                             |
| D-578     | `run_main` or `entry::set_program` sets the program's name and arguments for each host                           |
| D-579     | Static symbols are `cb$<kind>$<module path>$$<name>`; one defined again differently is an error                  |
| D-580     | Static names use fully qualified types; static closures capture static dictionaries                              |
| D-581     | A type without arguments is its nominal descriptor; builtin nominal descriptors and their names                  |
| D-583     | Built-in tuple `show` code is located at `<builtin>`                                                             |
| D-585     | Every `@std_hooks` hook of a module with a code unit is compiled and registered                                  |
| D-586     | Nested maps and sets compare, hash and print on the walk's worklist, never the Rust stack                        |
| D-590     | A value of an external type is the header and a raw handle, with a layout of its own                             |
| D-591     | A JS-only function stays in the native program, and a constant that reaches it gets E0077                        |
| D-595     | A test thunk returns `Nil` or its `Err` text; the host prints a test's panic report                              |
| D-596     | Each test runs on a 64 MiB stack, like `main`                                                                    |
| D-598     | When `cheby test` writes its lines and blocks, and the layout of the std self-test report                        |
| D-599     | The std self-test checks std through the in-memory package `std_self_test`                                       |
| D-600     | `@flags` is split at whitespace into words, appended in order, with no quoting                                   |
| D-601     | The `cheby` command runs its subcommand on a 256 MiB thread, a stopgap for deep recursion                        |
| D-602     | A `dyn` forwarder is keyed by the interface function and the receiver's interface                                |
| D-603     | The descriptor of `dyn` of a builtin interface keeps the general symbol, with an empty module path               |
| D-607     | A REPL redefinition takes over a slot only with an equal type signature, undone if rejected                      |
| D-611     | REPL items and entry statics use the module path `<repl>`, with generations per name and text                    |
| D-613     | The body of a REPL entry runs on a 64 MiB stack, its constants on 8 MiB                                          |
| D-614     | `< ` lines of a REPL transcript are standard input, fed after the input line before them                         |
| D-615     | `cargo xtask cross-check` parses each REPL input as module items and as statements                               |
| D-617     | The constant memory limit counts one evaluation's live bytes, checked before each allocation                     |
| D-619     | The JS range check walks a type graph of at most 65,536 nodes                                                    |
| D-620     | `CHEBY_DUMP_DIR` dump files, and the builds and outputs that `check-determinism` compares                        |
| D-622     | `-j` is global and sizes rayon's pool of workers with 256 MiB stacks                                             |
| D-623     | Ziv's loop stops at 2048 bits, and the fast phase reads generated tables                                         |
| D-627     | Session functions satisfy interfaces for session types through forwarders                                        |
| D-630     | A std spec test that needs a module importing its own lives in that module                                       |
| D-631     | Helper items of std tests are named by a written path in a test                                                  |
| D-632     | MIR lowering and code generation run in parallel and take results in a fixed order                               |
| D-633     | No compiler pass recurses per element of a list pattern                                                          |
| D-634     | `cheby_rt_list_slice_owned` consumes a list at its last use and slices a unique one in place                     |
| D-635     | `CHEBY_RT_STATS` prints the runtime's counters, and `CHEBY_RT_POISON=0` turns off unit-test poison               |
| D-638     | REPL transcripts may start with a `// @decisions:` header, which `cargo xtask coverage` counts                   |
| D-641     | Until M6, Windows CI builds every test but runs only those that execute no generated code                        |
| D-642     | An allocation that cannot be served panics with `out of memory`; over the const limit it is E0076                |
| D-643     | Code generation binds MIR locals to CLIF values directly, with no `cranelift_frontend` variables                 |
| D-644     | D-247's throughput budget holds at M1 (104k to 107k lines/s per core) and stays as written                       |
| D-658     | `CHEBY_THREADS` sets the scheduler's thread count; an invalid value stops the program, status 1                  |
| D-660     | `[runtime]` in `cheby.toml` sets `fiber-stack` and `main-stack`, from 1 MiB to 16 GiB                            |
| D-662     | `cargo xtask cross-check` also parses the `cheby` blocks of `docs/stdlib`                                        |
| D-663     | Example 022 keeps its `todo`, with W0009 in `expected.stderr`                                                    |
| D-664     | M2 ships the seven Cheby collections of tier 1 and benchmarks them before and after Perceus                      |
| D-676     | OQ-P7: own `naked_asm!` context switch                                                                           |
| D-680     | OQ-P8: integrated `mio` poller, no io_uring in v1                                                                |
| D-681     | Sockets move from M2 to M3                                                                                       |
| D-696     | The unwinding backend is chosen by measurement at the slice checkpoint                                           |
| D-714     | Windows: thread backend with unwinding until M6 (superseded by D-3147)                                           |
| D-719     | The reference-evaluator fuzzer moves to M3                                                                       |
| D-721     | Sanitizers on a scheduled, dated-nightly workflow                                                                |
| D-722     | Every example runs at `CHEBY_THREADS` unset, 1 and 2                                                             |
| D-724     | Every build treats a global deadlock as fatal and exits with status 103                                          |
| D-728     | Pending stdlib spec tests listed per milestone                                                                   |
| D-730     | Runtime dependencies: `mio`, `parking_lot`, `crossbeam`                                                          |
| D-733     | Unwinding by return-flag propagation (ADR-0061); U4 deletes the `try_call` prototype                             |
| D-735     | Unwinding misses D-702's 3% compile reference; a package after U4 reduces the cost                               |
| D-741     | A pending spec test of a later milestone may be absent too                                                       |
| D-742     | `CHEBY_UNWIND_EDGES=off` is the measurement switch; `CHEBY_UNWIND` is gone since U4 (D-733)                      |
| D-747     | Thread variant trials take the base goldens; the harness adds `@threads=N` for its own N                         |
| D-748     | `CHEBY_HARNESS_SCALE` multiplies the harness timeouts, from 1 to 100                                             |
| D-754     | Temporary std subset of checkpoint 1: stub kernels until T1 and L1                                               |
| D-759     | `bench-compile`'s RC column leaves out drops in unwind cleanup pads                                              |
| D-760     | RC group accepted on its geometric mean; a later package brings each benchmark within 3% of M1                   |
| D-766     | C1's target: build throughput no more than 10% below `base` at 100k and 1M (missed, D-776)                       |
| D-767     | C1 keeps the never-raise kernel table; it does not count toward the target                                       |
| D-768     | `CHEBY_RT_STATS` event counters count only on demand                                                             |
| D-770     | A raise in code built with `CHEBY_UNWIND_EDGES=off` reports, then exits 101 once                                 |
| D-776     | C1 missed D-766 (11.0% and 13.5% below `base`); accepted, measured again after Perceus                           |
| D-777     | Pad chains in each function's own direction; package U6 fixes the quadratic pads                                 |
| D-778     | P1 improves when head's RC geometric mean beats M1's baseline, each within 3%                                    |
| D-779     | Borrowing is inferred across a build's units; test builds may get other masks                                    |
| D-780     | P5 splits list, map, interpolation and tuple literals; general splitting later                                   |
| D-781     | P6 adds a nightly workflow for the fuzz targets; H1 extends it                                                   |
| D-782     | L1 tears down a test's detached fibers in the sequential runner                                                  |
| D-786     | A fiber blocked inline in IO is skipped at exit until the blocking pool (I1)                                     |
| D-787     | Borrowing also in package-visible functions, never in `pub` ones                                                 |
| D-788     | Pad chains may also nest; each function takes the mode with the fewest pads                                      |
| D-795     | Up to 1024 worker slots; `set_thread_count` retires workers through `YIELD`                                      |
| D-809     | The program generator lives in `cheby_test_support`; `rc_differential` runs in every CI run                      |
| D-810     | Tuple literals over 32 fields are filled field by field; reuse (P2) must know the form                           |
| D-811     | The pieces of a split literal are continuation functions, symbol kind `cont`                                     |
| D-812     | Borrowing crosses a package's modules; owned at package boundaries and for `pub` (D-250)                         |
| D-813     | In test builds, editing a test can rebuild modules whose package-visible functions it tail-calls                 |
| D-815     | A stop waits for fibers on the blocking pool, then gives up after two polls 5 ms apart                           |
| D-818     | `@blocking` calls go through a generated C-ABI shim, symbol kind `blk`                                           |
| D-823     | Standard input has a buffered fast path that skips the pool for lines already read                               |
| D-825     | Each worker caches up to 4 free stack slots for its own spawns, outside D-749's limit                            |
| D-826     | ROB4-2's channel fix: borrow the channel and align its state to 128 bytes; PMb times it                          |
| D-831     | The REPL's AddressSanitizer run moves from L2 to H1's sanitizer jobs                                             |
| D-833     | Each test has its own domain and leak check; supersedes D-805                                                    |
| D-843     | `bench-compile`'s RC column counts fused forms once and leaves cleanup pads out                                  |
| D-844     | `rc_differential` needs 25 of 40 programs to reuse and runs Perceus a third time, poison off                     |
| D-853     | Every example also runs as `<name>@rc=naive`; CI job `rc-naive` runs UI and `test-std` naive                     |
| D-854     | The collections' naive reading is the 4b tree under `CHEBY_RC=naive`, M6's baseline                              |
| D-855     | OQ-P13: a collection stays in Cheby within 1.5x of a persistent Rust tree, under Perceus                         |
| D-860     | A monitor thread surveys a domain's fibers twice to confirm a deadlock; pending counts per domain                |
| D-862     | Until the push, local runs of the nightly job script are the sanitizer and Miri evidence                         |
| D-863     | Sanitizer reports only in dependencies are suppressed with a reason; Cheby's own are fixed                       |
| D-864     | The slot cache stays unless slower beyond the layout band in 4 of 5 rounds at a thread count                     |
| D-865     | Fusion sinks at most 8 `dup`s to a point where they neither cancel nor fold (ROB7-2)                             |
| D-866     | The inline reuse paths keep their compile cost; splitting long functions is the lever                            |
| D-872     | Runtime unit tests scale their time bounds by `CHEBY_HARNESS_SCALE`; the sanitizer jobs set 10                   |
| D-873     | The runtime's private-pool tests carry the Windows ignore, as D-714's rule reads                                 |
| D-874     | D-641's list of tests Windows does not build gains the CLI's and driver's pipe and FIFO tests                    |
| D-881     | LeakSanitizer on for `jit` and `ui-deadlock`, off where programs keep objects; the header says why               |
| D-882     | `cargo xtask sanitize` is the one driver of the sanitizer and Miri jobs, nightly and local                       |
| D-883     | A stable `ci.yml` step runs clippy on the runtime with each `cheby_sanitize` value                               |
| D-884     | Miri runs the runtime's pure modules in 15 groups, leaks ignored, with `PROPTEST_CASES=4`                        |
| D-886     | `test.toml`'s `timing` is an optional boolean; a wrong type, or `timing` with `skip-run`, exits 2                |
| ~~D-887~~ | Superseded by D-1555                                                                                             |
| D-888     | Every variant of a `timing` example runs in the serial group: 24 trials, 30 under 4 threads                      |
| D-889     | M2's reading misses D-247 by 9.3% to 9.6% (90.4k-90.7k lines/s per core), from unwinding; reported               |
| D-890     | mimalloc v3 is the global allocator of `cheby` and AOT executables, not of sanitizer builds                      |
| D-892     | macOS on x86-64 is not supported; CI drops its job, and M6's matrix has five native platforms                    |
| D-893     | An owned slice releases cut elements only it holds; borrowed slices stay views that may keep them                |
| D-894     | `list::slice`, `take`, `drop` and `split_at` cut a list in place at its last use                                 |
| D-895     | CI's `bench-gate` fails a change that slows the RC group or `rc/list_pipeline` by more than 10%                  |
| D-896     | An `Accepted-Slowdown: D-NNN` trailer citing a decision the change adds passes the gate                          |
| D-897     | `bench-gate`: rows the base cannot run are ungated; runs on `main` are never cancelled                           |
| D-898     | `cargo fuzz` builds with the address cfg and a 6 GB RSS limit; `check` runs without LeakSanitizer                |
| D-899     | `bench/runtime/json/` times `std::json` (`roundtrip`, `value`); reported, never gated                            |
| D-902     | `bytes::get` and `bytes::read_i8` return static `Some` objects, so they never allocate or raise                  |
| D-903     | Package-visible kernel `string::add_json_quoted` quotes and escapes `std::json`'s strings                        |
| D-904     | Package-visible kernel `bytes::json_plain_end` finds the plain runs of `std::json`'s strings                     |
| D-905     | Package-visible kernel `string::from_byte_range` reads `std::json`'s string and number texts                     |
| D-906     | `std::json` keeps open arrays and objects in a chain of cells that each step rewrites in place                   |
| D-907     | Freeing reads a free-shape table; a fiber allocates and charges through its control block                        |
| D-908     | A pattern reads its elements and fields before its spreads, so a dying list is cut in place                      |
| D-909     | `list_uncons` reads a pattern's element and spread in one call, moving it out of a unique list                   |
| D-910     | Generated code reads a list's length from its root (offset 24 of D-563), now part of the ABI                     |
| D-911     | Field reads move before a sibling projection is consumed, so a dying record's list updates in place              |
| D-912     | `cheby run` keeps Cranelift's optimizer off; a one-field type keeps its own object                               |
| D-913     | Non-PIC code; runtime and foreign symbols through per-module import words (ADR-0064)                             |
| D-914     | One format-neutral code record per module is cached and loaded by cranelift-jit (ADR-0064)                       |
| D-915     | `cheby_link` replays each record into one object per link; objects are never cached                              |
| D-916     | Calls between Cheby functions go through slots in executables too                                                |
| D-917     | Hidden global linkage; symbol kinds `mod`, `image` and `imp`; masks in slot names                                |
| D-918     | Code and statics fixed by their key are local copies in each object                                              |
| D-919     | Module records `cb$mod$<path>`, registered by one runtime routine in every host                                  |
| D-921     | One fixed CPU feature set per target: x86-64-v2, and each OS's base aarch64                                      |
| D-923     | Changed modules compile eagerly and whole; lazy compilation only if OQ-P11 needs it                              |
| D-924     | The first slice builds 001 from in-memory records; `cheby build` reads the cache (N9)                            |
| D-928     | New staticlib crate `cheby_rt_exe` with mimalloc; the workspace has 21 crates                                    |
| D-929     | `cheby build` finds the runtime archive next to `cheby`; CI builds it and no test skips                          |
| D-930     | `cheby build` checks the archive's runtime ID before every link                                                  |
| D-933     | `cheby build` links with `cc` from `PATH`, fixed flags, under the final basename                                 |
| D-934     | Executables are bit-identical, and `check-determinism` compares them                                             |
| D-935     | Executables on macOS arm64 and Linux x86-64 and arm64; Windows waits for M6                                      |
| D-936     | M3 builds for the host only; other platforms come with M6's bundled linker                                       |
| D-938     | Line tables in every object; macOS executables carry no debug map until M6                                       |
| D-940     | OQ-P9: a `[native]` table with C sources and system libraries (ADR-0063)                                         |
| D-956     | The cache is a content-addressed store of blobs and records, with no locks                                       |
| D-957     | The build ID hashes the compiler's and std's sources and the runtime ID                                          |
| D-959     | `CHEBY_CACHE` or the OS cache directory; a temporary cache if it cannot be written                               |
| D-966     | A module that holds a reached item is compiled whole                                                             |
| D-968     | Local masks over the load set's units; other packages over all their modules                                     |
| D-972     | `check-determinism` compares two fresh caches, and cold against warm builds                                      |
| D-973     | Cache-hit tests through `CHEBY_CACHE_LOG`; the exit criterion names D-812's callers                              |
| D-974     | OQ-P11 is read on `wide` and `deep` at 1M lines, five edits each, on `ubuntu-24.04`                              |
| D-975     | D-247's throughput is still read in memory; cold columns with a cache are reported                               |
| D-976     | No deferred performance item in M3; direct std kernel calls come first after it                                  |
| D-980     | Std is compiled into the global cache on first use; a pre-filled cache is M6 packaging                           |
| D-987     | Tier 3 lands as `time`, `net`, `file`, the HTTP client, the HTTP server, `process`                               |
| D-1025    | Every runnable example also runs as `<name>@aot`, an executable at every thread variant                          |
| D-1026    | UI tests may use `// @command: build`                                                                            |
| D-1027    | `{http_fixture}` in `args` and `env` goldens names a local HTTP server, for 031                                  |
| D-1028    | The reference evaluator lives in `cheby_test_support`, and `rc_differential` uses it                             |
| D-1029    | Formatter core and `cheby new` beside M3; the LSP core lands with M4 after CP3                                   |
| D-1033    | M3 runs as five checkpoints, each with a verification package and a stop for the user                            |
| D-1034    | Agents draft, the user answers, and drafts are logged before the package that needs them                         |
| D-1035    | M3's exit readings run on `ubuntu-24.04` through `bench.yml`, which the user triggers                            |
| D-1036    | M3's dependencies: `cranelift-object`, `object`, `socket2`, `httparse`, the TLS crates                           |
| D-1037    | No release profile and no full debug info in M3                                                                  |
| D-1043    | UI tests may set environment variables with a `<name>.env` file; trials remove `CHEBY_BACKTRACE`                 |
| D-1049    | `std::context`, clocks in context and seeded random streams are tier 4, implemented in M4                        |
| D-1054    | Stdlib additions land in two batches; a new module joins the tier of the milestone that ships it                 |
| D-1104    | Windows targets use x86-64-v2 and Armv8.0, the flags of Linux, until M6 settles them                             |
| D-1118    | The cache root's owner and permission checks run on Unix only; M6 adds the Windows check                         |
| D-1128    | Tests and `xtask` never use the developer's cache, only fresh owner-only temporary ones                          |
| D-1132    | No module is checked twice; a warm `run`, `test` and `build` check only misses (D-1256, D-1285)                  |
| D-1140    | The `@aot` trial and UI build tests compare the build's output followed by the executable's                      |
| D-1141    | UI build tests are never blessed; their goldens are written by hand                                              |
| D-1142    | A UI build test whose build fails compares the build's status and output, and runs nothing                       |
| D-1143    | A UI build test builds into a fresh temporary directory, as the `@aot` trial does                                |
| D-1144    | `CHEBY_TEST_KEEP_CACHE` names a cache directory that the harnesses and `xtask` never delete                      |
| D-1145    | The program differential compares standard error only where the reference evaluator fixes it                     |
| D-1150    | `cheby fmt` uses 100 columns, the width the user chose at CP2 (D-1252)                                           |
| D-1162    | Executables hold the toolchain's source paths until M6's distributed toolchain remaps them                       |
| D-1173    | The hidden `CHEBY_POSITIONS=off` turned source positions off until M4 removed it (D-1317)                        |
| D-1174    | Linux executables hold the runtime archive's debug paths, the toolchain checkout's too, until M6                 |
| D-1180    | `cheby check` compiled std without borrow masks until K6 cached std's one code (D-1264)                          |
| D-1187    | Every command but the REPL evaluates constants on `plain` code, std's one code from K6 (D-1264)                  |
| D-1190    | The REPL evaluates constants in its session JIT, with std's one code from K6 (D-1264)                            |
| D-1202    | `[native]` with sources or libraries is a tool error on Windows until M6                                         |
| D-1213    | E0038's probes import `std::context`; a unit test uses a made-up module                                          |
| D-1217    | Every JIT host compiles each unit alone into a code record; std's records are stored from K6                     |
| D-1223    | `--reuse-report` read no code record until K4d replayed the reuse lines beside it (D-1257)                       |
| D-1250    | K4d ends the warm check from source for `run` and `test`, N9 for `build` (D-1285)                                |
| D-1251    | Every record keeps its source positions, for `cheby run`, `cheby test` and `cheby build`                         |
| D-1252    | `cheby fmt`'s width is 100 columns; T1b reformats the examples and std at 100 in wave 9                          |
| D-1253    | N9 lands linker GC of record entries in wave 10, names as offsets, no layout version change                      |
| D-1254    | Wave 9's gate reads x86-64 through `bench.yml` with the time outside `main` split                                |
| D-1255    | A wave's commit pauses when rc or `rc/list_pipeline` reaches 1.05 on the Apple M3 or x86-64                      |
| D-1271    | `bench-run --split` splits the time outside `main` by subtraction, on x86-64 and the Apple M3                    |
| D-1272    | A wave's x86-64 reading runs on a candidate commit on a side branch; `aot` moves only after it                   |
| D-1277    | The hidden `CHEBY_PHASES` writes a command's exclusive phases once, at its end, for OQ-P11 readings              |
| D-1278    | OQ-P11's `main` edit is an unused `let` first in `main`, so the program prints what it printed cold              |
| D-1279    | `bench-compile --restarts` times RB-3's three causes of a warm restart on a fixture of its own copy              |
| D-1280    | `bench-compile`'s cold `check` and `build` columns, on an empty cache and with std's records cached              |
| D-1281    | `bench.yml` with `-f compile=true` reads OQ-P11, the restarts and D-247 in steps that never fail it              |
| D-1283    | `check-determinism` writes `build`, `run` and `test` into both caches; every warm constant must hit              |
| D-1284    | D-960's stress test: eight `cheby check` processes start together on one cold cache, in five rounds              |
| D-1301    | A K9 gate triggers on a reading over its budget when its phase is the largest and at least 40%                   |
| D-1302    | No K9 fallback in M3; the best, our own loader, still leaves `deep` at about 2.7 s and 3.4 s                     |
| D-1303    | RB-3's warm restart stayed for M3; M4 checks the missed modules in place instead (D-2369)                        |
| D-1304    | X1 reads D-247's latency budget and brings options to revise it, such as a budget per shape                      |
| D-1305    | The cache's cold cost is accepted at CP3; a cold `run`'s profile is read in X1's window                          |
| D-1310    | Wave 12's x86-64 reading is carried to the committed tree, once; D-1272 stands for later waves                   |
| D-1314    | A budget's number covers the slowest CPU seen on `ubuntu-24.04`'s label, today the EPYC 7763                     |
| D-1315    | OQ-P11 settles on a budget per shape: 0.65 s on `wide`, 6.5 s on `deep`, which M6 enforces                       |
| D-1316    | D-247's throughput is 20,000 lines/s per core on `ubuntu-24.04`, on `xtask`'s in-memory path                     |
| D-1317    | M4 removed `CHEBY_POSITIONS` and the positions byte of cache keys                                                |
| D-1318    | Wave 13's x86-64 reading is carried to the log commit's tree, once; D-1272 stands for later                      |
| D-1319    | M3's exit stands with the nightly's failures; one change after the bump fixes them, no re-gate                   |
| D-1320    | The stress mode sends a fiber that has run to an idle worker, any other to the global queue                      |
| D-1321    | A fiber pinned to a blocked thread, and pool calls that wait for each other, stay limits until M6                |
| D-1322    | Miri leaves `nightly.yml` for `miri.yml`, with a job limit of its own                                            |
| D-1323    | The stress mode's idle worker has an empty targeted queue; D-1320's race and figures are corrected               |
| D-1324    | A refused worker thread hands its slot's queued fibers to the global queue                                       |
| D-1325    | The fix takes one `bench.yml` dispatch, and D-1255's stop line reads it; no re-gate                              |
| D-1326    | The second nightly and the fix's bench reading read clean, but for `fuzz (check)`                                |
| D-1327    | A literal of 2^128 or more is E0071, and an update on an interface or type parameter E0058                       |
| D-1328    | A body dropped with no error anywhere is an internal compiler error                                              |
| D-1329    | A session import that lost its item stays, and each use is E0042                                                 |
| D-1330    | A recheck finishes, and a new signature from it reaches the callers                                              |
| D-1331    | A module new at a `:reload` can be imported                                                                      |
| D-1332    | A warm command tells a private item from an item in error                                                        |
| D-1333    | A `main` of another target is no `main`                                                                          |
| D-1334    | A reader of a constant follows every redefinition                                                                |
| D-1335    | What the split brought: the uploads on a cut, `upload-artifact@v7`, the dated nightly's test                     |
| D-1336    | This change takes one nightly and one `bench.yml` dispatch, with no candidate and no re-gate                     |
| D-1337    | Executables run under both sanitizers, in a step `aot`                                                           |
| D-1338    | `rc_differential` runs twice, with a plain and a sanitized `cheby`                                               |
| D-1339    | MemorySanitizer is not used                                                                                      |
| D-1346    | `bench-compile` gets an AOT table, read through the `cheby` binary                                               |
| D-1347    | Two tracks: last good text makes diagnostics, live text answers queries (ADR-0076)                               |
| D-1348    | The server's diagnostics match `cheby check`, not `cheby build`; M5's exit sentence changes                      |
| D-1349    | Constants run in a child at the first clean report, then on save, never in the server (ADR-0077)                 |
| D-1350    | `cheby_lsp` reaches the phases through `cheby_driver::analysis` re-exports, with no new edge                     |
| D-1351    | `lsp-server` 0.10 and `lsp-types` 0.97, synchronous; `cheby_driver` gains no external crate                      |
| D-1352    | `cheby_cli` gets a fourth harness, `lsp`, binding from day one under the M1 default tag                          |
| D-1353    | The server's scope: §13.11, the common requests, four groups and a Perceus reuse lens                            |
| D-1354    | The server is built in multi-agent waves on `lsp`, with three Zed checkpoints                                    |
| D-1363    | The server and its children neither read nor write the build cache                                               |
| D-1389    | Rename and refactors verify their edits by a stateless tolerant run on a query thread                            |
| D-1410    | One hidden command, `cheby __backend`, with one job per process: `constants` or `ownership`                      |
| D-1416    | Memory facts stop before code generation, through `Roots::Analysis`                                              |
| D-1517    | `lsp` merges into `main` after checkpoint 2's fixes; later waves follow in groups, one PR each                   |
| D-1518    | The Zed extension stays a dev extension, version 0.2.0 on its `main`, until W18                                  |
| D-1553    | cargo-nextest replaces `cargo test` everywhere; CI pins 0.9.151; doctests do not run                             |
| D-1554    | `cargo xtask test` gives one nextest run one fresh shared cache, deleted at the end                              |
| D-1555    | Timing trials run alone (`num-cpus` threads); harness trials take 2 threads; one libtest run                     |
| D-1556    | Harnesses write pending verdicts to `CHEBY_TEST_VERDICTS`; `xtask test` prints the summary                       |
| D-1557    | `tests/color.rs` is a libtest-mimic target: one trial per UI test and per example                                |
| D-1558    | CI profile: no fail-fast, 2 retries, slow at 60 s, killed after 15 periods, JUnit uploaded                       |
| D-1559    | `xtask junit-report`: the JUnit report as a job summary and an unzipped HTML page per job                        |
| D-1560    | More lints (unsafe docs, hash order, enum wildcards, some `nursery`); CI runs typos, taplo, etc.                 |
| D-1561    | `sanitize-cfg` clippies the workspace and checks fuzz/; a cfg-only build names no runtime                        |
| D-1562    | Under ASan, `jits_commit_only_what_they_use` skips its process-memory bound; per-JIT checks stay                 |
| D-1563    | Workstream 4.6 (`std::context`, clocks, seeded streams) is built on native first, JS with 4.3                    |
| D-1571    | A fiber's context is a persistent map in the runtime's HAMT, one pointer per fiber                               |
| D-1573    | `provide` and `with` are Cheby over swap kernels; scopes and entries restore the context                         |
| D-1574    | The seeded stream is fiber state beside the bindings, not a context entry                                        |
| D-1575    | `std::log` is the planned std module once `std::context` ships; E0038's probes import it                         |
| D-1576    | The context work adds the example `request_context`, 033, which binds as an M3 example (D-1582)                  |
| D-1577    | Context's cost gate: fiber benchmarks and `time::now` before and after, stop at 1.05                             |
| D-1582    | Context's new UI tests and REPL transcripts bind at once; `request_context`'s `test.toml` names M3               |
| D-1586    | Context's cost gate: one benchmark's median `main` time at 1.05 stops, after a rerun; no x86-64                  |
| D-1592    | Context's final reading also times three provided values against an empty context, with no stop                  |
| D-1596    | Context's cost gate also reads `rc/map_updates` and the `collections` group, stop at 1.05                        |
| D-1614    | `std::log` is a tier-4 module in Cheby with no kernels, and ships on native before M4                            |
| D-1628    | `@std_call_site` passes a log call's path, line and column to the function's constructor                         |
| D-1631    | The checker swaps in the constructor, MIR lowering makes the location; cache and AOT tests                       |
| D-1633    | No std module is planned once `std::log` ships; E0038 keeps only its made-up probe module                        |
| D-1635    | `std::log` is built in four committed steps; example 034 `logging` binds as an M3 example                        |
| D-1636    | A warm build reaches and evaluates a `priv` constant of std; no encoding or hash changes                         |
| D-1663    | `miri.yml` runs the Miri groups in four jobs side by side, each with its own 350-minute limit                    |
| D-1664    | Three tests of the `list` group take a smaller size under Miri, where they ran for hours                         |
| D-1666    | `fiber::yield_now` ships on native with 4.7's other kernels, before the JS scheduler                             |
| D-1676    | Edit goldens are checked through the server's diagnostics and range formatting, not `cheby check`                |
| D-1677    | The rename sweeps: a capped number of renames per example, plus `rename_sweep` and `rename_run`                  |
| D-1696    | "Satisfy interface…" is built in W11 with the other stubs, over its own scan for near misses                     |
| D-1697    | G1 (W10 and W11) also fixes the false errors of this repository's `std/` in the editor                           |
| D-1700    | A std checkout's files are checked in the editor as package `std`, from the checkout's texts                     |
| D-1708    | The std checkout's session is a wave of its own, WS, between W10 and W11                                         |
| D-1712    | The applied-edit check passes a reflow of whole-name swaps and opens each edited closed file                     |
| D-1716    | `rename_sweep` takes its symbols by a fixed stride; its measured cost is logged                                  |
| D-1721    | The applied-edit check polls `cheby/status` with the `empty` client and compares errors only                     |
| D-1725    | The sweeps shrink to 30 renames per `rename_sweep` trial and 50 per `examples/*` trial                           |
| D-1726    | E0042's help in a std checkout lists the checkout's items, from a list its run owns                              |
| D-1735    | A fix within one file is formatted, and the applied-edit check holds it to `cheby fmt`'s form                    |
| D-1738    | A kept set of hunks widens until closed, at most eight rounds, with a cancel check before each                   |
| D-1757    | A list of several leaves keeps the leaf at each end under a big root (id 29); ends cost O(1)                     |
| D-1758    | `list::push` and `list::prepend` are std intrinsics over helpers that own their arguments                        |
| D-1759    | Owned pattern steps at an end of a list are written inline; `abi::list` joins the ABI                            |
| D-1760    | Budget bounds and failure rules for the fold of a big root's leaves into its tree                                |
| D-1761    | A self tail call is a jump inside its function, with the entry check in the loop                                 |
| D-1762    | `ordered_map` keeps its order as links through its hashed index, with no sorted tree                             |
| D-1763    | A list literal prepends up to eight leading elements onto its first spread                                       |
| D-1764    | A scalar literal constant is not evaluated, and its own module reads the literal                                 |
| D-1765    | A direct call of a plain std kernel is its foreign call at the call site                                         |
| D-1766    | The release profile is built now, in parts: `--release` on `build`, `run` and `test`                             |
| D-1767    | Code keys hold the profile; constants run on debug code; release compiles a package anew                         |
| D-1768    | Release code calls Cheby functions directly, with the borrow mask in the symbol                                  |
| D-1769    | Release code is compiled with Cranelift's `speed`                                                                |
| D-1770    | Release inlines calls on lowered MIR within a budget, then cleans up boxes and branches                          |
| D-1771    | Release backtraces lack inlined frames; panics, output and exit status match debug                               |
| D-1772    | A free that kills no field skips the worklist; `free_unique` takes the size from generated code                  |
| D-1773    | `list::get` and `map::get` matched at once build no `Some`; helpers `map_find`, `map_value_at`                   |
| D-1774    | Reading kernels borrow their arguments; `list::get`/`set` on a one-leaf list are inline                          |
| D-1775    | The entry check's slow paths save every register and are called with `preserve_all`                              |
| D-1776    | Release inlining takes bodies from the build's other units and std's by name                                     |
| D-1777    | Std's kernel bindings, release masks and bodies may cross into a package's build (ADR-0082)                      |
| D-1778    | Std's release bodies and masks are one sealed cache record, decoded on demand                                    |
| D-1779    | A numeric std kernel that is one instruction compiles to it: `convert`, `float_sqrt`, `wrapping`                 |
| D-1780    | Release devirtualizes, clones functions for known dictionaries and callbacks, unboxes in clones                  |
| D-1781    | A list pattern step on a shared leaf is inline; raw `Float`s in list leaves measured, not built                  |
| D-1782    | Release reads scalar constants of every module as their values, computed ones from images                        |
| D-1783    | A list element that is only unboxed to a `Float` is read as the number, with no count update                     |
| D-1784    | Generated code takes and gives back cached blocks inline; slow paths save every register                         |
| D-1785    | A direct `map::upsert` calls its callback from generated code, in steps around one slot                          |
| D-1786    | The entry check's slow paths take six arguments, all in registers on x86-64                                      |
| D-1787    | `list::sort_with` and `heap`'s updates call their comparison from generated code, in steps                       |
| D-1788    | A matched `bytes::get` is a bounds test and a load in generated code                                             |
| D-1789    | String `==` tests the lengths first; the JSON escape scans read eight bytes at a time                            |
| D-1790    | The global allocator calls `mi_malloc` for word-aligned requests, through `libmimalloc-sys`                      |
| D-1824    | Module generators pass a 1.05 gate on compile-time readings in wave 1 of 4.10                                    |
| D-1846    | `std::gen` and `std::property` join tier 4, native first; tests on JS are OQ-P15                                 |
| D-1847    | Property testing is built in four waves, M4's workstream 4.10, after one design change                           |
| D-1848    | Std's tests adopt properties wave by wave; those of core modules live in `std::property`                         |
| D-1851    | The manifest's `kind`: `program`, the default, or `library`                                                      |
| D-1852    | `cheby build` in a library compiles every module and links nothing                                               |
| D-1854    | Only a library can be a dependency                                                                               |
| D-1856    | Path dependencies come before git dependencies, the lockfile and fetching                                        |
| D-1857    | A path dependency is identified by its name and major, in symbols too                                            |
| D-1860    | An override in the root manifest gives a local directory a git identity; comes with git                          |
| D-1876    | `git` on `PATH` fetches; nothing of a repository is checked out or run                                           |
| D-1878    | SHA-256 checksums through `ring`, verified by every command; not on Windows until M6                             |
| D-1881    | Only `add`, `update` and `fetch` use the network                                                                 |
| D-1889    | Example 030's dependency is a fixture over the system's SQLite, with a fixed commit                              |
| D-1892    | An example that serves has a session, its trial `@session`, and stays `skip-run`                                 |
| D-1893    | Example 030 is an example of M4                                                                                  |
| D-1896    | Dependencies' modules have the local package's records; keys hold the exact version and limits                   |
| D-1897    | Borrowing of dependencies is inferred over the modules a program loads, as the local package's                   |
| D-1898    | `dependency_cache` compares warm with cold after each edit; hidden `CHEBY_DEP_CACHE=off`                         |
| D-1899    | A library's build reads and writes `cheby run`'s code records; every module is checked                           |
| D-1900    | The dev profile optimizes every crate at level 1; the LSP harness waits after a refused move                     |
| D-1901    | `std::secret` is a tier-4 module in Cheby with no kernels, and ships on native before M4                         |
| D-1940    | `cargo xtask decisions`: `show`, `search`, `next-id` over every branch, and `lint` in CI                         |
| D-1944    | `--format json`: diagnostics and tool errors as JSON Lines on standard error, every command                      |
| D-1945    | Helps marked as sure fixes at the source; `cheby check --fix` applies them, four rounds                          |
| D-1946    | `cheby test --format json` results on standard output; `--report-failures-only`                                  |
| D-1947    | `cheby doc <path>`: signatures and doc comments of std, the package and its dependencies                         |
| D-1948    | `cargo xtask affected`: the checks of CI that changed files can fail, and `--run`                                |
| D-1949    | `cheby check`, `run` and `test` take a single `.cheby` file, and `check` and `run` take `-`                      |
| D-1950    | `cargo xtask test` builds the runtime archive first; `cargo xtask doctor` reports stale things                   |
| D-1951    | A syntax error stops the later phases for its module and that module's importers only                            |
| D-1952    | `cheby guide` and `AGENTS.md` in `cheby new`: a guide for coding agents, checked by tests                        |
| D-1953    | Imports in three blocks (std, other packages, own), written by `cheby fmt`, reported by W0014                    |
| D-1954    | Function calls nest at most three deep; a fourth level is the warning W0015                                      |
| D-1955    | `cargo xtask test-std` fails on a warning in a std module, whatever the filter                                   |
| D-1956    | CI runs on pushes to `main`; on other branches only by hand (`workflow_dispatch`)                                |
| D-1957    | Std's self-test runs W0005 over std: a package-visible std item nothing in std uses fails it                     |
| D-1958    | `cheby completions <shell>`: a script that asks `cheby`, on `clap_complete`'s unstable engine                    |
| D-1959    | Completion of diagnostic codes, module paths, `.cheby` files, test names and `cheby doc` paths                   |
| D-1960    | Bash's completion script and answers are `cheby`'s own, for `::` paths and names with spaces                     |
| D-1961    | Wave 1 of 4.10 gives each case its stream and hash seed, as choices 0 and 1 that shrinking keeps                 |
| D-1962    | Wave 1 gives each case a capture of its own; no capture marks                                                    |
| D-1970    | Wave 1 leaves outside handles, endless waits, the clock, `exit` and `with_child` uncontrolled                    |
| D-1971    | Wave 2's controlled cases may start children of `std::process`; a wait on one is never a deadlock                |
| D-1979    | Wave 1 keeps the reported run's backtrace for `cheby test`'s failure block, a runtime change                     |
| D-1982    | The guide gains a section on property tests when wave 1 ships `std::property`                                    |
| D-1983    | Nightly steps explore example 035 and std with other seeds; `cargo xtask test-std --seed`                        |
| D-1984    | D-1824's baseline is the commit before the first module imports `std::gen`; two more programs                    |
| D-1986    | One kernel contract for `std::property`: the case is Rust data on the fiber, `std::gen` has none                 |
| D-1988    | Wave 1 pins the imports of `std::gen` and `std::property`; later-wave page tests stay pending                    |
| D-1993    | Example 035 is `035_inventory_properties`                                                                        |
| D-2013    | Std's generators move into `std::gen` after D-1824's gate stopped; see D-2016                                    |
| D-2014    | Std's properties of every module live in `std::property`; see D-2017                                             |
| D-2015    | No std module but `std::property` imports `std::gen`, none imports `std::property`; see D-2018                   |
| D-2016    | Std's generators move into five area modules under `std::gen`, which keeps D-1823's imports                      |
| D-2017    | Properties of the moved types live in their area module, which imports `std::property` for them                  |
| D-2018    | Only `std::property` and the area modules import `std::gen`; area imports pinned one by one                      |
| D-2022    | Each reading of D-1824's gate reads std's first use in 31 rounds; a STOP waits for the user                      |
| D-2023    | `std::gen::web` holds properties of `std::http` and imports `std::property` for them                             |
| D-2034    | `std::gen::clock` holds the time and selector properties and imports `std::property`                             |
| D-2035    | Example 037 `job_queue_properties` is an M3 example of controlled cases, with a nightly step                     |
| D-2036    | On the thread backend a case keeps wave 1's spawn and timer panics until M6                                      |
| D-2060    | Wave 2 of 4.10 reads D-1577's gate against 966b606b and 046610a3, stopping at 1.05 on either                     |
| D-2064    | Wave 2 reads D-1984 against 966b606b and F1d, stopping at 1.05 on either                                         |
| D-2092    | The code of controlled cases is reached through a table, so only users of `std::property` link it                |
| D-2099    | Std functions that keep a frame may be inlined again, at the user's call; D-861's waits still not                |
| D-2100    | Wave 2 accepts `lib_property`'s warm row at 1.062 against F1d; it still stops at 1.05 on wave 1                  |
| D-2103    | `std::bigint`: `BigInt` as a tier-4 library type, no literals, native before M4                                  |
| D-2104    | `BigInt` is `Small(Int)` within ±(2⁵³−1) on every target, else `Big(Bytes)` limbs                                |
| D-2105    | `%` calls `rem` through `std::ops::Rem` on types other than the numeric types                                    |
| D-2106    | `bigint::from_int` and the sized `from_`; `from_bigint` in int, i64, u64 and float                               |
| D-2107    | `std::bytes` imports no module, so `std::int` may import `std::bigint`                                           |
| D-2108    | `BigInt` arithmetic mirrors `std::int`, without the overflow-only functions                                      |
| D-2109    | `BigInt` text follows `std::int`, and its debug text is its digits                                               |
| D-2110    | `std::bigint`'s kernels run in constants                                                                         |
| D-2111    | `BigInt` kernels: own 64-bit limbs, Karatsuba from 32 limbs, Knuth division                                      |
| D-2112    | The help for an unknown `BigInt` names `bigint::BigInt`                                                          |
| D-2113    | Example 037 computes big factorials, Fibonacci numbers and powers                                                |
| D-2114    | Releases: per-platform archives on GitHub Releases for three platforms, unversioned names                        |
| D-2115    | The runtime archive is embedded in `cheby` behind the feature `bundled-runtime`                                  |
| D-2116    | The embedded archive is written to `v1/runtime/<id>/`; `CHEBY_RT_ARCHIVE` comes first                            |
| D-2117    | Version `0.1.0`, nightlies `-nightly.YYYYMMDD`, `--version` shows the commit and its date                        |
| D-2118    | `cargo xtask dist`: profile `dist`, debug info stripped, paths remapped, notices                                 |
| D-2119    | Linux releases built in `manylinux_2_28` (glibc 2.28); macOS signed ad hoc                                       |
| D-2120    | `release.yml`: gated tags make draft releases, a daily nightly, smoke tests on old systems                       |
| D-2121    | `install.sh` installs into `~/.cheby/bin` and adds it to the shell's `PATH`                                      |
| D-2122    | `cheby self update` fetches a release with `curl` and `tar`, only in released toolchains                         |
| D-2123    | The release's smoke test runs on Rocky Linux 8 on both architectures, without fail-fast                          |
| D-2124    | `std::uuid` is a tier-4 module in Cheby with no kernels, and ships on native before M4                           |
| D-2130    | `std::digest` is a tier-4 module over kernels that use `ring`, and ships on native before M4                     |
| D-2140    | Cranelift 0.138 and the latest dependencies; `object` and `gimli` at Cranelift's versions                        |
| D-2146    | `map::pop`, with `ordered_map::pop` and `sorted_map::pop`, returns the value and the rest                        |
| D-2147    | A direct `list::fold` over a direct `string::split` takes the parts one at a time                                |
| D-2148    | `heap`'s helpers are package-visible, so release clones them with `compare` inlined                              |
| D-2168    | The refactor sweeps: at most 20 per `refactor_sweep`, 8 per `refactor_run`, 50 per `examples/*`                  |
| D-2193    | Example `038_job_queue_properties`: main took 037 for big numbers while wave 2 was on its branch                 |
| D-2195    | Waves 3 and 4 read D-1577 against main 0c6337b1 and D-1984 against wave 2 on that main                           |
| D-2200    | Wave 3 adds std's bounded-queue machine over a channel; a machine of `std::file` waits                           |
| D-2202    | `run_parallel` spawns `max(2, fibers)` fibers; on the thread backend it waits for M6                             |
| D-2222    | The simulated network lives in `sched/case/net.rs` behind D-2092's table, with a lock of its own                 |
| D-2227    | Network tests live in `std::gen::web`; a loopback ping-pong and a size are read for information                  |
| D-2248    | A call modulo cons builds around a `Nil` hole and jumps to a destination-passing clone, `mcons`                  |
| D-2251    | On JS the clone of a call modulo cons is a loop that writes its hole; an exit item of M4                         |
| D-2252    | JS hosts are Node 24+, Bun 1.4+ (D-2316) and browsers; Deno leaves v1 and M4's exit criteria                     |
| D-2256    | `--bundle` joins hand-written JS by our own joiner over limited forms; a JS parser in `cheby`                    |
| D-2262    | OQ-P15: `cheby test --target js` runs `-j N` host processes by module under the parent's report                  |
| D-2263    | All of property testing is built on JS in M4, the simulated network included                                     |
| D-2273    | OQ-P14: files and output synchronous on Node and Bun, standard input `@async`                                    |
| D-2275    | Node and Bun run std's HTTP code over `./net.mjs`; only a browser binds `fetch`                                  |
| D-2281    | A higher-order function may be emitted plain and as a generator; its cache key holds the variant                 |
| D-2282    | On JS a trampoline only for tail calls that can close a cycle, found per module                                  |
| D-2286    | Examples and UI run tests run on Node; CI on Node 24 and Bun; a browser smoke test, three engines                |
| D-2288    | One JS record per module is compiled and cached; the link step decides calls and counts                          |
| D-2289    | A fiber on JS is a chain of `yield*`; a kernel that may wait returns a marker instead                            |
| D-2291    | Lists on JS are views of shared arrays; maps and sets are owner-edited hash tries (D-2292)                       |
| D-2294    | The trampoline is decided over the whole program's graph of tail calls, not per module                           |
| D-2297    | A JS build writes TypeScript declarations of `run` and of `cheby:ffi`                                            |
| D-2298    | The JS parser and minifier is `oxc` 0.163, pinned to the exact version                                           |
| D-2309    | A function that always waits exists on JS only as a generator; others have up to two variants                    |
| D-2313    | On JS a case switches only where an operation may suspend; polls count toward the limit                          |
| D-2344    | `cheby verify` is its own command, with a pinned SMT solver fetched on first use (D-2348)                        |
| D-2360    | A Lean 4 model in `formal/`: a runnable interpreter and proofs in three parts (D-2361)                           |
| D-2362    | The model's three proofs gate 1.0; the fibers part has stated theorems and a fallback (D-2363)                   |
| D-2365    | A differential fuzz target runs generated programs on the model, on native and on JS                             |
| D-2366    | Kani harnesses for the runtime's pure groups and a TLA+ model of the scheduler, nightly (D-2367)                 |
| D-2368    | `CHEBY_POSITIONS` is gone; the `settings` cause is `CHEBY_UNWIND_EDGES=off`                                      |
| D-2369    | A warm command checks modules whose records are missing in place, with no restart                                |
| D-2370    | A decoded interface numbers its items as the source does; warm facts hold the places                             |
| D-2371    | `xtask` runs on the allocator that `cheby` ships; 20,000 lines/s per core stands                                 |
| D-2372    | The context work passes its cost gate, with the cost of an empty scope accepted                                  |
| D-2373    | M3's slower code generation against M2 is accepted                                                               |
| D-2374    | M4 is done, read on Linux x86-64 and in CI; `tests/milestone` names M5                                           |
| D-2375    | The memory marks read their own analysis build, `backend::lower_analysis`, which compiles nothing                |
| D-2378    | Memory facts older than the package say so; only those of an edited function hide                                |
| D-2395    | "Generate JSON functions" is written on resolve and checked by `verify`                                          |
| D-2397    | "Apply all sure fixes" makes the edits of `cheby check --fix` in the open file                                   |
| D-2417    | Extract and inline move code only where it is evaluated as often and in the same order                           |
| D-2431    | A change of a dependency read in place reruns the packages that read it                                          |
| D-2432    | The LSP trials of example 030 run with its git dependency fetched                                                |
| D-2436    | W14 to W19 reach `main` in one pull request, with checkpoint 3 after it                                          |
| D-2437    | An example in a doc comment is compiled as a module of its own that imports the documented one                   |
| D-2439    | The examples of `docs/stdlib` are std's doc examples, and a test compares them                                   |
| D-2440    | `cheby doc` writes pages for the `pub` items of one package                                                      |
| D-2443    | `cheby new` sets up `docs/` for GitHub Pages                                                                     |
| D-2447    | The playground compiles in the browser: the compiler and `cheby lsp` as `wasm32-wasip1` in a worker              |
| D-2449    | The site's editor is CodeMirror 6 with `@codemirror/lsp-client`                                                  |
| D-2450    | The site ships std's records, made by a native build; JS records of std are keyed by `js`                        |
| D-2452    | The playground is built outside the workspace, with WASI stubs for `region` and `cranelift-jit`                  |
| D-2453    | The playground's build ID is `cheby_cli`'s with fixed settings and the playground's own inputs                   |
| D-2454    | The site ships the records of std that a run of the module opens, found by `trim.mjs`                            |
| D-2455    | A compiler without native code evaluates constants with a JS program that its host runs                          |
| D-2456    | The playground edits packages of several modules, with arguments, environment and input                          |
| D-2457    | Tests built for a page: one ES module whose `run` runs them                                                      |
| D-2458    | Constants evaluated through JS: the time limit, every failure, `cheby check`                                     |
| D-2459    | A constant cannot wait for the host: such a kernel panics in constant evaluation                                 |
| D-2460    | The playground has its own repository, with cheby and tree-sitter-cheby as submodules                            |
| D-2461    | The site: Learn, a track of exercises whose tests run on the page, Playground and Docs                           |
| D-2462    | The site highlights with tree-sitter-cheby's queries through `web-tree-sitter`                                   |
| D-2463    | The page checks its constants beside the browser's language server                                               |
| D-2464    | Checkpoint 3 passes with nothing to fix                                                                          |
| D-2465    | `zed-cheby` goes to Zed's extension registry after 1.0, a dev extension until then                               |
| D-2466    | M5 is done, read on Linux x86-64 and in CI; `tests/milestone` names M6                                           |
| D-2467    | M6 ends at the candidate `v1.0.0-rc.1`; a new M7 holds the proofs, `cheby verify` and 1.0                        |
| D-2468    | Contracts, `cheby verify`, the `std::json` redesign and capabilities gate 1.0                                    |
| D-2469    | ~~Contracts, capabilities and the JSON redesign in M6, `cheby verify` in M7~~ Superseded by D-2535               |
| D-2470    | Windows is built on the user's x86-64 machine, a Rex host; aarch64 is read from CI                               |
| D-2471    | `cheby build` needs no C compiler, linker or SDK installed, on all five platforms (ADR-0102)                     |
| D-2472    | lld is one pinned executable embedded in `cheby`, written to the cache; a stop above 20 MB                       |
| D-2473    | Stub libraries from the archive's imports: glibc 2.28 with start code, and `libSystem`                           |
| D-2474    | The `cc` link line is deleted once lld links five platforms                                                      |
| D-2475    | `cheby build --platform <os>-<arch>` builds for any of the five platforms                                        |
| D-2476    | The host's pack is embedded; another platform's is fetched on first use, SHA-256 pinned                          |
| D-2477    | `[native]` C code: the host's compiler, host builds only; `clang-cl` or `cl` on Windows                          |
| D-2478    | Std is compiled on first use on every platform; no compiled std ships. Supersedes D-256                          |
| D-2479    | Windows uses the MSVC ABI with Microsoft's libraries fetched and a static CRT (ADR-0103)                         |
| D-2480    | Debug info on Windows is CodeView in a PDB, with no DWARF there                                                  |
| D-2481    | Full debug info: inlined calls, variables in debug builds, formatters for three debuggers                        |
| D-2482    | `cheby` writes a macOS executable's `.dSYM` itself                                                               |
| D-2483    | D-267 stands at three; a nightly job enforces the budgets, and its first reading settles OQ-P12                  |
| D-2484    | Release records for a package's modules in M6; D-252 only at 5% or more on map-heavy programs                    |
| D-2485    | D-1321's limits get a session and a fix in M6, with the TLA+ model; Kani is M7's                                 |
| D-2486    | The full kernel review of D-274 is in M6                                                                         |
| D-2487    | Each decision the spec cites gets a test or a listed reason; `xtask coverage` then fails CI                      |
| D-2488    | Thirty consecutive green nights of fuzzing, sanitizers and Miri before the candidate                             |
| D-2489    | The Lean lane starts when the sessions on capabilities and `std::json` are logged                                |
| D-2490    | `v0.1.0` is cut when five platforms install, at CP2; M6's exit cuts `v1.0.0-rc.1`                                |
| D-2491    | An executable without `[native]` code is the same bytes from every host; an exit criterion                       |
| D-2492    | M6 has lanes L, W, D, R, F and H, checkpoints CP1 to CP3 and eleven exit criteria                                |
| D-2493    | Each lane of M6 has its own branch, merged at its part of a checkpoint                                           |
| D-2494    | M6's size, about 80 packages against M3's 53, is accepted; nothing moves to M7                                   |
| D-2495    | M7's file is `m7-release.md`; `cheby verify`'s questions are M7's; other features stay aside                     |
| D-2496    | A package declares capabilities, and naming a gated std function without one is an error (ADR-0104)              |
| D-2497    | Seven names: `net-connect`, `net-listen`, `file-read`, `file-write`, `process`, `env`, `foreign`                 |
| D-2498    | A declaration covers the package's own code, not what its dependencies use                                       |
| D-2499    | The root manifest's `[grants]` grants each git package its set; a missing grant is a compile error               |
| D-2500    | Programs declare as libraries do; a single file and the REPL have every capability                               |
| D-2501    | Only std functions that acquire from plain data are gated; functions over handles are free                       |
| D-2502    | The 36 gated functions of `file`, `io`, `net`, `http`, `process` and `env`                                       |
| D-2503    | Std marks a gated function with the std-only attribute `@std_capability("name")`                                 |
| D-2504    | A gated function never counts toward satisfying an interface                                                     |
| D-2505    | Every name that resolves to a gated function counts, on every target; a module import is free                    |
| D-2506    | `test` blocks and doc examples need no capability                                                                |
| D-2507    | `@external` or a `[native]` table needs `foreign`, which implies no other name                                   |
| D-2508    | `capabilities` is a list beside `targets`; `[grants]` is keyed by git URL as `[overrides]` is                    |
| D-2509    | Path dependencies declare and are listed, but need no grant                                                      |
| D-2510    | `cheby add` writes grants for packages new to the build; `cheby update` prints and writes none                   |
| D-2511    | `cheby capabilities` lists a build's packages with their sets and grants; a listing, status 0                    |
| D-2512    | Warnings for an unused capability, a wide grant and a grant of a package not in the build                        |
| D-2513    | Adding a capability needs no new major                                                                           |
| D-2514    | A missing capability is reported at the name, a missing grant at the root manifest with its chain                |
| D-2515    | Capabilities are not effects: types are unchanged, and the Lean model gets no rule                               |
| D-2516    | M6's F2 is seven packages, F2.1 to F2.7, about 9.5 of M3's size                                                  |
| D-2517    | `BigInt` divides by Burnikel and Ziegler's method from 128 limbs                                                 |
| D-2518    | `BigInt` text by divide and conquer, from 16 limbs written and 1024 read                                         |
| D-2519    | `@std_call_site(constructor, counts)`: a call-site function that counts toward interfaces                        |
| D-2520    | `BigInt`'s divisions panic at the caller, through `div_at` and its three siblings                                |
| D-2521    | Refinement types are refined aliases, `type Port = Int where p => …`, transparent (ADR-0105)                     |
| D-2522    | `where` becomes a keyword                                                                                        |
| D-2523    | A refined alias checks parameters, returns, fields, annotated lets, closure parameters, constants                |
| D-2524    | Refinements inside data are checked by walking the value, in every build                                         |
| D-2525    | Function values crossing a refined function type are wrapped; arguments only, never twice                        |
| D-2526    | A call through an interface checks the refined aliases of its signature; satisfaction unchanged                  |
| D-2527    | Refined aliases may be generic, and a refined alias of one checks both conditions                                |
| D-2528    | Refined aliases are defined by translation into contracts and wrappers; no new type rule                         |
| D-2529    | A refined alias is as visible as the signatures that use it, and so is its condition                             |
| D-2530    | Refinement checks fail with the contract messages of D-2339, with the alias and a path                           |
| D-2531    | Contracts are checked in every build; proved checks are left out (ADR-0106)                                      |
| D-2532    | `requires` is checked by the caller and `ensures` at the return, in every package                                |
| D-2533    | A non-self tail call out of a function with `ensures` skips the check                                            |
| D-2534    | A contract must not reach an external, checked statically through interfaces                                     |
| D-2535    | `cheby verify` is built in M6 with contracts, refined aliases, capabilities and `std::json`                      |
| D-2536    | Builds leave out the checks that `cheby verify` proved, and never run the solver                                 |
| D-2537    | `cheby.proofs`: sorted text, one hashed line per proved obligation, committed                                    |
| D-2538    | Dependencies' proof files are trusted like their code                                                            |
| D-2539    | The solver is Z3                                                                                                 |
| D-2540    | Z3 comes from a mirror in `cheby-lang`'s releases, SHA-256 pinned in `cheby`                                     |
| D-2541    | `[verify]` holds `modules`, `level` and, for the strict level, `target`                                          |
| D-2542    | `cheby verify` exits with 0 when everything is proved and 1 otherwise                                            |
| D-2543    | A `decreases` measure is an `Int` or a tuple of them; mutual recursion needs one per function                    |
| D-2544    | The prover models std's arithmetic for the strict level; std writes no overflow clauses                          |
| D-2545    | The prover models the higher-order functions of std's collections (ADR-0107)                                     |
| D-2546    | In a verified module, a refined function type is assumed by the closure and proved at calls                      |
| D-2547    | A failed proof with literal values is printed as a `test` block                                                  |
| D-2548    | The panics `cheby verify` rules out, OQ-13-9 as proposed with contract checks                                    |
| D-2549    | `cheby fmt` forms of clauses, invariants and refined aliases; OQ-04-7 and OQ-04-9 settled                        |
| D-2550    | M6 grows by about 14 to 20 packages of M3's size for this session                                                |
| D-2551    | Proved checks are left out of `cheby test` and the REPL too. Supersedes D-2355                                   |
| D-2552    | A tail call through an interface skips the check of a refined result                                             |
| D-2553    | In verified modules, functions with refined parameters are values only where covered                             |
| D-2554    | Wrapper and interface checks fail at the call; others at the written type                                        |
| D-2555    | Refined parameters and fields are checked before written clauses and invariants                                  |
| D-2556    | Annotations in `let assert`, `let guard` and `use` are checked as in `let`                                       |
| D-2557    | A call through a value inside a contract counts as reaching an external                                          |
| D-2558    | `cheby.proofs` hashes an encoding version, not Z3's; builds warn on their own stale lines                        |
| D-2559    | JSON encoders give `json::Json`, opaque text that is valid by construction (ADR-0108)                            |
| D-2560    | JSON encoders: `null`, `bool`, `int`, `float`, `string`, `object`, `array`, `list` and more                      |
| D-2561    | `json::to_pretty_string` re-indents a `Json` in one scan                                                         |
| D-2562    | `json::Value` stays for documents of unknown shape                                                               |
| D-2563    | The old JSON API is replaced; F4 migrates example 011, the code action, std and the log line                     |
| D-2564    | The new decoders still report every error, with placeholders                                                     |
| D-2565    | A repeated key: the last occurrence wins, and a replaced one's errors are dropped                                |
| D-2566    | Spike F3.1 measures two decoder designs; F3.2 chooses, and settles `decode_value`                                |
| D-2567    | `json_roundtrip` aims at three times Rust, a goal and not a gate                                                 |
| D-2568    | Lane F gains F3.1 and F3.2, about one package more                                                               |
| D-2569    | `--platform` builds native; with `--target js` it is a tool error                                                |
| D-2570    | A build with `--platform P` writes to `build/P/`, with `.exe` for Windows                                        |
| D-2571    | `[verify]`: opt-in, `level` defaults to first; `cheby verify` takes modules, `--check`                           |
| D-2572    | Interface functions name their parameters; F17 migrates about 130 files                                          |
| D-2573    | Interface functions carry `requires` and `ensures`, checked through bounds (ADR-0109)                            |
| D-2574    | An interface's clauses follow the rules of a function's                                                          |
| D-2575    | One level of checks inside a check                                                                               |
| D-2576    | An interface's checks sit in its dictionary entries; a proved pair has none                                      |
| D-2577    | `cheby verify` proves a type against an interface where the two meet                                             |
| D-2578    | Std states two laws: `io::Source` block sizes and `Compare` antisymmetry                                         |
| D-2579    | Std ships the proofs of its own pairs, and CI runs the prover on std                                             |
| D-2580    | A user type's interface checks stay until it is verified                                                         |
| D-2581    | Lane F gains F17 to F20, about 4.75 packages                                                                     |
| D-2606    | Release backtraces show the frames of inlined calls, as debug ones do                                            |
| D-2607    | Inline scopes in MIR positions and an `inlined` table in module records                                          |
| D-2608    | UI tests may run in both profiles with `@profiles: debug, release`                                               |
| D-2614    | The scheduler's TLA+ model in `docs/models/scheduler`, one model of the four parts                               |
| D-2616    | TLC 1.8.0 pinned by hash, run by `cargo xtask tla` in the nightly workflow                                       |
| D-2617    | Mutations and D-1321's limits are model checks that must fail                                                    |
| D-2622    | Contract checks are compiler-made `Check` items that the caller or the construction calls                        |
| D-2623    | D-2575's level of checks is a word of each fiber, at byte 48 of `ExecCtx`                                        |
| D-2636    | A `cheby_driver` test holds std's `@std_capability` marks to D-2502's table and pages                            |
| D-2637    | Tests name their capabilities: `// @capabilities:` in single-file UI and LSP tests                               |
| D-2638    | `cheby new` writes `capabilities = []`                                                                           |
| D-2644    | `cheby build --debug-info` asks for full debug info, in both profiles                                            |
| D-2645    | Code records keep the debug info; the linker writes it only when asked                                           |
| D-2650    | Full debug info is verified by `llvm-dwarfdump`, gdb and lldb where installed                                    |
| D-2656    | The model checks H2's fix of D-1321's limits under `Fix`, in four checks that must pass                          |
| D-2657    | H3 splits into H3.1 to H3.4: the pin, the monitor's move, the pool, and the documents                            |
| D-2662    | `cargo xtask bench-budgets` reads the budgets as medians of five rounds and fails on a miss                      |
| D-2663    | D-267's ratio: release over debug `cheby build` of `deep` at 100k lines, std's records cached                    |
| D-2664    | The nightly job `compile-speed budgets` runs `bench-budgets` on the reference runner                             |
| D-2665    | OQ-P12 settled provisionally: D-267 stands at three on a local 1.51, and the first nightly confirms              |
| D-2668    | A CI guard fails when a function the scheduler's model names changes alone                                       |
| D-2669    | `cheby verify --check` proves from an empty cache                                                                |
| D-2670    | F21: tests that try to make a line of `cheby.proofs` stale                                                       |
| D-2671    | `requires` clauses that cannot hold are an error of `cheby verify`                                               |
| D-2672    | `cheby verify --mutate` plants faults in proved bodies; CI runs it on std                                        |
| D-2673    | `docs/guide/trust.md`, and the guide's rules on contracts                                                        |
| D-2675    | A refined alias's condition is a `Check` item `<Alias>$where`, checked as an invariant's                         |
| D-2686    | The capability check: sites kept in front records, compared by package in every command                          |
| D-2696    | A source test holds the kernels that call closures to a list read against D-2652                                 |
| D-2704    | The mirror builds Z3 5.5.0 from its source on five hosts: its binaries need newer glibc and macOS                |
| D-2705    | Z3's mirror is the release `z3-<version>`, made once; `cheby` pins its sums in `z3.sha256`                       |
| D-2706    | `release.yml` runs the mirrored Z3 on all five platforms; a stable release needs every sum                       |
| D-2707    | `cheby verify` fetches Z3 into `v1/solver/`, checks its sums, or takes `CHEBY_Z3`                                |
| D-2708    | `[verify]`: `modules` required, of the package, once each; `target` one of `targets`                             |
| D-2709    | Until the prover, `cheby verify` checks, readies Z3 and stops with a tool error                                  |
| D-2712    | `code.toml` names each modeled function as `<file>: <path>`; one that does not resolve fails                     |
| D-2713    | A modeled function changes when its tokens do, not its comments or layout                                        |
| D-2714    | `reviewed.toml`, written by `model-guard --review`, records a change the model still describes                   |
| D-2715    | CI's guard compares a push with its previous head, a dispatched run with its merge base                          |
| D-2716    | F25: the playground follows M6, without `cheby verify`                                                           |
| D-2717    | F7.1: invariants checked once a call modulo cons completes its value                                             |
| D-2718    | F11: an alias's interface entry carries the shape of its checks                                                  |
| D-2719    | F11: refined aliases in signatures and fields get requires and invariant checks                                  |
| D-2720    | F11: a walk checks in order and stops at the first failure                                                       |
| D-2721    | F11: a failed check inside data adds a ` value:` line with the path                                              |
| D-2722    | F11: a named type's walk is a function, a list's a loop                                                          |
| D-2723    | F11: a constant's failed check is a compile error with the assertion's message                                   |
| D-2730    | The pending list of a call modulo cons: counted references, a number each when needed                            |
| D-2746    | The monitor moves a busy worker's runnext fiber with the worker's own swap, under its gate                       |
| D-2748    | Three `loom` models: the monitor's take, its gate at a stop, and its wake against a searcher                     |
| D-2754    | L2: the Linux line of `lld` alone, with D-1112's flags and what `cc` added                                       |
| D-2755    | L2: stub libraries written in-process from a pinned table at glibc 2.28                                          |
| D-2756    | L2: the start code is fixed machine code, with `libc_nonshared`'s wrappers                                       |
| D-2757    | L2: weak imports newer than glibc 2.28 stay null                                                                 |
| D-2758    | L2: `check-native-libs` checks the table against the archive and the host                                        |
| D-2759    | L2: `lld` alone on Linux without `[native]` code; `cc` otherwise until L4                                        |
| D-2760    | L2: lld keeps D-913's rule for `R_X86_64_PLT32`                                                                  |
| D-2761    | L2: a foreign `@external` name keeps the host's default version                                                  |
| D-2762    | L2: CI links every example with `lld` alone on both Linux platforms                                              |
| D-2767    | glibc 2.36 is the oldest supported; builds keep binding 2.28; smoke tests on Debian 12                           |
| D-2768    | F11.1: walks of refined values as a heap work list guided by shapes; no depth bound                              |
| D-2769    | F11.2: the results of `@external` functions are checked after the foreign code returns                           |
| D-2770    | F11.1: a walk's plan in terms of the type's parameters; descriptions built level by level                        |
| D-2771    | F11.1: a walk's items are linked tuples, and a failure's path follows them out                                   |
| D-2772    | F11.2: an external function's checked body makes its wrapper's call; no kernel when checked                      |
| D-2780    | F9: what a function reaches is a fact of its interface, published once its bodies are checked                    |
| D-2792    | L3: the macOS line of `lld` alone, with `-dead_strip_dylibs`, chained fixups and macOS 13.3                      |
| D-2793    | L3: text stubs of `libSystem` written from the link's own imports                                                |
| D-2794    | L3: libiconv's interface binds to a stub of libiconv                                                             |
| D-2795    | L3: the ad-hoc signature and `LC_UUID` are lld's, checked against their layout and derivation                    |
| D-2796    | L3: `lld` alone on macOS without `[native]` code; `cc` otherwise until L4                                        |
| D-2797    | L3: CI links every example with `lld` alone on macOS; `check-native-libs` checks the stubs                       |
| D-2802    | F2.5: `cheby add` grants each new URL its packages' union, after the dependency, and prints it                   |
| D-2803    | F2.5: `cheby add` and `cheby update` print each package whose set changed                                        |
| D-2804    | F2.5: `cheby capabilities` prints a line, or a JSON object, per package with its set and grant                   |
| D-2807    | F2.6: the language server offers E0086's, E0087's and E0088's help lines as quick fixes                          |
| D-2819    | F12: a shape holds function types; its check part and its wrap part                                              |
| D-2820    | F12: values wrapped at parameters on entry, bindings, results and fields                                         |
| D-2821    | F12: a wrapper's failed check is at the written function type                                                    |
| D-2822    | F12: a wrapper carries its type's text, and the runtime finds it in a chain                                      |
| D-2823    | F12: lists, tuples and named values are built again around wrappers                                              |
| D-2824    | F12: the release profile folds no wrapper yet                                                                    |
| D-2829    | H6: `tests/untestable.toml` lists each decision no test can pin, with its reason, checked                        |
| D-2830    | H6: a `// @decisions:` line above a Rust `#[test]` names what it pins, for coverage                              |
| ~~D-2831~~ | Superseded by D-2981                                                                                             |
| D-2832    | H6: a decision of a feature a later package builds stays in the gap for that package                             |
| D-2839    | A failed check's message after `as` may call any function; `result::expect` shows the error again                |
| D-2840    | F12.1: function values wrapped at external parameters and in `Map` and `Set`, and data rebuilt in constant stack |
| D-2841    | F14: `cheby verify` reports each obligation not proved as E0090, E0091 or E0092, then counts on stdout           |
| D-2842    | F14: `--check` and `--mutate` are tool errors until `cheby.proofs` lands (F16)                                   |
| D-2843    | F14: std has no models until F15; its functions keep their contracts and terminating bodies                      |
| D-2844    | F14: one query per obligation, each its own Z3 process with seed 0 and a fixed step limit                        |
| D-2861    | F18: an interface function's contract is checked by the items `<Interface>$<fn>$requires` and `$ensures`         |
| D-2862    | F18: a failed check of an interface's contract is located in the interface                                       |
| D-2863    | F18: a package with contracts holds checking entries over an unchecked package, and entries of tail calls        |
| D-2864    | F18: a clause through `Self` is left out where the type's functions in the package reach foreign code            |
| D-2871    | F3.1: the decoder spike is `bench/json-spike`, a package outside std, run in interleaved rounds against Rust     |
| D-2874    | F3.2: the decoders list their fields, `decode::object1` to `decode::object8`; the `use` chain goes               |
| D-2876    | F3.2: every decoder also reads a `json::Value`, and `json::decode_value` uses it                                 |
| D-2877    | F3.2: `object8` is the largest, and `decode::map2` joins the object decoders of a larger record                  |
| D-2878    | F3.2: "Generate JSON functions" writes object decoders                                                           |
| D-2879 | `cheby verify` turns off Z3's nlsat, so every query ends on its limit of steps, and a time limit only guards against a fault |
| D-2880 | F16: a line of `cheby.proofs` stands for one check, which the prover and the builds number with one function |
| D-2881 | F16: a line's hash is a SHA-256 over the checked code, computed in the toolchain on every platform |
| D-2883 | F16: a build marks proved checks in the checked bodies, and lowering leaves them out on every target |
| D-2884 | F16: a proof leaves nothing out while it may assume an `ensures` clause that a tail call skips and that is not proved |
| D-2885 | F16: proved checks are part of the build cache's keys, and the cache keeps the solver's answers |
| D-2890 | F16: the tests that need Z3 fail in CI when it is missing |
| D-2896 | F12.1: on JS each fiber has its own level of contract checks |
| D-2899 | F12.1: an `@external` function wraps the function values it passes to foreign code |
| D-2901 | F12.1: a `Map` is built again around its wrapped values without hashing a key |
| D-2902 | F12.1: a value of a recursive type is built again by a loop over a list of work on the heap |
| D-2903 | F12.1: an interface has one wrapping function per parameter and result to wrap, which its checked packages call |
| D-2904 | F12.1: no proof leaves out the wrapper of a value that unproved code may call |
| D-2905 | F4: object decoders compare keys in place with the kernel `bytes::equals_range` |
| D-2906 | F4: `std::json::scan` reads JSON text; `decode_value` reads a `Value` through views of one level |
| D-2907 | F4: `xtask/gen/json_object.mjs` writes `object1` to `object8` |
| D-2908 | F4: a syntax error still wins, but functions given to a decoder may have run before it |
| D-2909 | F4: `http::json` and `uuid::to_json` use `json::Json` |
| D-2911 | F4: `json_roundtrip` before and after the redesign, against Rust |
| D-2920 | D3: every macOS executable gets a `.dSYM`, with line tables, or full debug info when asked |
| D-2921 | D3: the executable and its `.dSYM` are staged and replaced together |
| D-2922 | D3: the linked addresses come from the linker's map file |
| D-2923 | D3: one compile unit per module in one DWARF, with nothing of dropped functions |
| D-2924 | D3: the runtime's and C code has names and no lines in a `.dSYM` |
| D-2925 | D3: the `.dSYM` is laid out as `dsymutil`'s |
| D-2926 | D3: `lldb` steps through 001 in CI on macOS, and the rest is checked on every Unix host |
| D-2927 | D3: a `.dSYM` holds `.debug_aranges`, through which `lldb` finds the module of an address |
| D-2935 | F15: the prover reads some std functions as their own body at each call, with their overflow as obligations of the call |
| D-2936 | F15: the contents of a `Map` and a `Set` are unknown functions of the value, and `Bytes` is a sequence; no order is known |
| D-2937 | F15: the invariant of a fold is the refined alias of its accumulator, proved of the first one and of each result |
| D-2940 | F15: every model of the prover has a differential case on native and JS, and a pinned digest of the function's source |
| D-2944 | F15: at the strict level the report names the std functions without a model that are assumed not to overflow |
| D-2945 | F15: the prover's encoding is version 4, so older lines of `cheby.proofs` are stale |
| D-2946 | F15: what has no model in the prover, such as `int::pow`, `list::sum` and the order after `list::sort` |
| D-2950 | F26: the value of a function with `requires` clauses checks them at each call, located where it is named |
| D-2951 | F26: the value of a local function does so too, in place |
| D-2952 | F26: the package of an interface holds `<function>$checked` for a function with clauses |
| D-2953 | F26: operators and interpolated values check the clauses of the function they call |
| D-2954 | F26: `option::expect` and std's other call-site functions check their clauses as values |
| D-2955 | F26: in the REPL, a function with clauses never takes over the callers of another |
| D-2956 | F26: the prover proves the clauses of a function named as a value, and no proof leaves out the check |
| D-2957 | F26: only a check inside a check inside a check skips clauses, and the numbers' `/` and `%` panic on their own |
| D-2958 | F15 and F26: a top-level function with `requires` clauses may go to a modelled function of std, which proves them for the arguments it passes |
| D-2960 | F21: what is known of a value holds only on the path where the value exists |
| D-2961 | F21: a recursive function is a definition once its recursion is proved to end without reading it |
| D-2962 | F21: every call of a recursion is compared with the measure, those of operators, closures and values included |
| D-2963 | F21: a check inside a condition belongs to it, and a condition that may panic keeps its check |
| D-2964 | F21: a string literal with a character above U+2FA1F is unknown to the prover |
| D-2965 | F21: the prover's encoding is version 5, so older lines of `cheby.proofs` are stale |
| D-2966 | F21: a line also hashes interfaces' contracts, wrapped fields and the bodies of std functions that take functions |
| D-2967 | F21: one table of tests changes each thing that a line rests on, on native and JS, with a warm cache |
| D-2968 | F23: `docs/guide/trust.md` is a page of the repository, linked from the spec, and `cheby guide` does not print it |
| D-2980 | H6: a `// @decisions:` line above a `test(` in `runtime-js/tests/` names what it pins, for coverage |
| D-2981 | H6: `xtask coverage` fails on a gap, and `tests/coverage-gaps.toml` names the package that each open one waits for |
| D-2982 | H6: the checks of a constant's type use a work list, so a type that grows as it unfolds no longer crashes the compiler |
| D-2990 | F19: a proved pair of a type and an interface is one line of `cheby.proofs`, `TYPE meets INTERFACE` |
| D-2991 | F19: the line of a pair rests on the interface, the type, its functions with their bodies, and all that these name |
| D-2992 | F19: the package of a proved pair holds the type's functions, and still checks what the interface requires |
| D-2993 | F19: a line of a pair holds everywhere only from the package that declares both the type and the interface |
| D-2994 | F19: what the proof of a pair states, the function's own `requires` clauses included |
| D-2995 | F19: a call through a bound proves the interface's `requires` clauses and may assume its `ensures` clauses |
| D-2996 | F19: no proof rests on itself through a package |
| D-2997 | F19: what `cheby verify` reports of pairs |
| D-2998 | F19: the lines of pairs come with version 6 of the encoding |
| D-2999 | F19: a clause that hands on the package of `Self` takes the results of its calls away from proofs |
| D-3000 | F21: arithmetic on sized integers that a condition or a definition needs is proved to stay in range at the first level too |
| D-3001 | F21: the first level still assumes that the arithmetic of ordinary bodies fits, and an `Int` has no bounds there |
| D-3002 | F21: the functions that conditions call are found through every body |
| D-3003 | F21: a refined alias is of its own parameter, also after one without a name |
| D-3004 | F21: a function whose fold has an accumulator that is not proved gets no line |
| D-3005 | F21: a constant made from the order of a `Map` or a `Set` is unknown to a proof |
| D-3006 | F21: recursion through a package or an interpolation is recursion |
| D-3007 | F21: what a `decreases` clause shows and does not show |
| D-3008 | F21: the prover's encoding is version 6, F19's lines of pairs included |
| D-3009 | F19: a call checks the contract of the interface it names, where two embedded interfaces require one function |
| D-3010 | F25: the playground's package has its `cheby.toml`, in a tab, and the capability check reads it |
| D-3011 | F25: the page offers the line that an E0086 or E0087 asks for, and writes it by itself only for packages from before |
| D-3012 | F25: a program that needs what a browser lacks runs on the page, after a note that says what is missing |
| D-3013 | F25: `cargo xtask check-playground` type-checks the playground's compiler for `wasm32-wasip1`, nightly |
| D-3014 | F25: three exercises on contracts, refined aliases and capabilities, and the code of every lesson is tested |
| D-3015 | F25: during a milestone the playground pins a pushed commit of its branch |
| D-3020 | F21: the wrapper of a function type that takes functions with refined parameters has no line and stays |
| D-3021 | F21: a function value whose parameters take refined functions has an obligation wherever it crosses a type |
| D-3022 | F21: no line rests on the function values of a function that can return them unwrapped through a tail call |
| D-3023 | F21: each parameter of a function value is compared on its own |
| D-3024 | F21: `function_values.rs` sends function values along every route |
| D-3030 | F15: a type that holds a list of itself has one more value in the solver, which is no value of Cheby |
| D-3031 | F21: the definition of a function has an unknown value where no arm of a `case` gives one |
| D-3032 | F15: a field, and an element that `std::list` passes to a closure, are smaller parts for a recursion |
| D-3033 | F15: what a type says of its values holds of the values of the type inside them |
| D-3034 | F21: an obligation that ends on the limit is asked again with the facts that its goal reaches |
| D-3035 | F15: a counterexample holds only values that a program can build |
| D-3036 | F21: the prover's encoding stays version 6 |
| D-3040 | F20: `Compare` and `Source` state their laws, every type of std keeps them, and the clamps of `read_bytes` stay |
| D-3041 | F20: std compares the values of a caller outside tail position, so that a sort checks the law |
| D-3042 | F20: std's proof file holds pairs only, in every build, and no `cheby verify` of a user proves them again |
| D-3043 | F20: `cargo xtask verify-std` renews the file, `--check` runs in CI, and a test lists every pair |
| D-3044 | F20: the pair of a `List<T>` or of a tuple counts where those of its elements are proved |
| D-3045 | F20: `Source`'s pairs rest on a contract of the kernels behind `read_bytes` |
| D-3046 | F20: the proof of a pair knows the functions behind the packages it calls through, and goes by induction |
| D-3047 | F20: a model of `bigint::compare` |
| D-3048 | F20: what the laws cost, measured |
| D-3049 | F20: a promise or a pair of std that std's proof file does not hold counts as not proved in every condition |
| D-3050 | F21: what a call in a condition promises is a fact only when it is proved for all that the condition reaches |
| D-3051 | F21: a condition that calls a function whose promise is not proved keeps its check |
| D-3052 | F21: a closure that a `let` names is read by its body |
| D-3053 | F21: a function whose clause needs what is not proved gets no line |
| D-3054 | F21: a table says what stands behind each fact of a proof at each level of checks |
| D-3055 | F21: the prover's encoding stays version 6 |
| D-3056 | F21: an update of a field path counts as a construction of each record on its way |
| D-3057 | F21: a recursive local function that a contract reaches must end, and so must unverified functions that call each other |
| D-3058 | F21: a walk over the checked tree lists the forms it reads, and a test puts every form in a clause |
| D-3059 | F21: the report names a verified function that foreign code replaces on a target |
| D-3060 | F22: E0093 for a contract that cannot hold, whether the function is called or not |
| D-3061 | F22: a contract that the solver cannot judge is no error, and the report names it |
| D-3062 | F22: a type or an alias without values has the error, not the functions that take it |
| D-3063 | F22: the clauses of an interface are judged at the interface |
| D-3064 | F22: what an unproved callee promises and cannot hold is an error at the call |
| D-3065 | F22: the changes that `cheby verify --mutate` makes, in the checked tree in memory; E0094 |
| D-3066 | F22: a change that is proved to give the same function is only counted |
| D-3067 | F22: functions that promise nothing are named, and an endless recursion is told from a weak contract |
| D-3068 | F22: at most 64 changes for a function; a test lists those of std that no proof finds |
| D-3069 | F22: nothing of a changed body reaches the cache or a proof file |
| D-3070 | F21: the lines of a function that calls itself in tail position or modulo cons need all its `ensures` lines |
| D-3071 | F21: a table says where the compiler moves, merges or drops a check, and what stands behind the facts there |
| D-3072 | F21: a call modulo cons wraps the function values of its result |
| D-3073 | F21: the check of a result uses the type arguments of the outermost call |
| D-3074 | F21: the prover evaluates a computed callee before the arguments |
| D-3075 | F21: the report of the time limit names a busy machine |
| D-3076 | F21: the hash of a line has the `show` that an interpolation calls |
| D-3077 | F21: generated packages with contracts run with and without their proofs, nightly for 40 minutes |
| D-3078 | F21: the encoding stays version 6 for the sixth attack |
| D-3080 | F24: the guide's section on contracts, chosen from the mistakes of a newcomer |
| D-3081 | F24: the guide's test proves its contracts and changes the bodies |
| D-3082 | F24: the guide shows an interface and JSON |
| D-3083 | F24: the spec and E0091 say when a proof reads a callee's body |
| D-3084 | F15: a clause written as in another language gets the clause to write |
| D-3085 | F15: the solver is asked first with the cases of a list written out |
| D-3086 | F15: an obligation with a recursive function may still end on the time limit |
| D-3087 | F15: the generator of contracts has a family for the parts of lists |
| D-3090 | F21: a recursive call keeps the interface's promise only for arguments that the interface allows |
| D-3091 | F21: an interpolation is a function of its value only where `show` is one |
| D-3092 | F21: values of std that compare themselves may be equal and not the same |
| D-3093 | F21: a function value in a handle accepts every argument of its type |
| D-3094 | F21: a type that grows as it unfolds is refused by name |
| D-3095 | F21: a call that cannot return here is E0091 and no contradiction of the contract |
| D-3096 | F21: the generator writes interfaces, effects, handles, foreign functions and a second package |
| D-3097 | F21: the encoding stays version 6 for the seventh attack |
| D-3098 | F21: a run past a call of std knows that the function it passed on returned |
| D-3099 | F21: the rest of a part that starts before its list is not simplified |
| D-3100 | H4: no collection moves to a kernel, 0.25 to 1.27 times the persistent Rust tree |
| D-3101 | R3: what D-252's gate reads, and code per type is not built until the user has read it |
| D-3102 | The budgets after wave 9, read on a quiet machine |
| D-3103 | A code record holds its debug info as one run of bytes, read where it is asked for |
| D-3104 | The JIT looks runtime symbols up in one table, and its arena takes few segments |
| D-3105 | The items of a syntax node come from a sorted table |
| D-3106 | The walks of equality and hashing stay out of line |
| D-3107 | A release build lowers together what it can, and hashes an import once |
| D-3108 | Std's first use compiles its records without loading them |
| D-3109 | The budgets after the fixes, and what is left of the first use's growth |
| D-3110 | A kernel moves only when its Cheby version holds on both targets |
| D-3111 | How the factor is read for a kernel |
| D-3112 | What the moves may cost beside their time |
| D-3113 | The benchmark group `kernels` |
| D-3114 | A list that the runtime builds is filled leaf by leaf |
| D-3115 | The kernels that only std's tests called are gone |
| D-3116 | `take`, `drop`, `split_at`, `has_key` and the two `from_list` are Cheby over their kernels |
| D-3117 | `map::upsert` is an intrinsic, and no native kernel of std calls a closure |
| D-3118 | `map::pop` stays a kernel, for its one lookup |
| D-3119 | `is_empty` and `set::contains` stay kernels |
| D-3120 | The kernels of `std::string` stay |
| D-3121 | A loop over bytes or code points stays a kernel without a benchmark of its own |
| D-3122 | The integers of `std::bytes` stay kernels |
| D-3123 | The moves cost no first use, and the kernel review is closed |
| D-3130 | A link for Windows takes seven libraries of Microsoft |
| D-3131 | Microsoft's packages come from nuget.org and Visual Studio, pinned in a list |
| D-3132 | Microsoft's libraries are fetched into `v1/windows/`, checked before they are read |
| D-3133 | The licence prompt, `CHEBY_MICROSOFT_LICENSE=accept` and the record of the acceptance |
| D-3134 | Microsoft's libraries are kept in lower case, and a link names each |
| D-3135 | `cargo xtask windows-libs` makes the list, once a person has accepted the terms |
| D-3136 | `cargo xtask windows-link` links the runtime archive against the real libraries |
| D-3140 | Equality, hashing and debug printing stay one runtime routine in 1.0 |
| D-3141 | The Windows packages are worked on at the Windows host itself |
| D-3142 | On Windows the process that native symbols resolve in is a fixed list of system libraries |
| D-3143 | Generated code for Windows probes large frames                                            |
| D-3144 | Windows runs the tests of generated code that starts no fiber                             |
| D-3145 | The dumps name a module's file with `-` for `::`                                          |
| D-3146 | Windows grows a fiber's stack by its guard page                                           |
| D-3147 | No thread backend: every program runs on fibers                                           |
| D-3148 | Windows on aarch64 waits for W13 without a runtime                                        |
| D-3149 | The slow-path stubs and the backtrace entries on x86-64 Windows                           |
| D-3150 | A loopback connection asks once on Windows                                                |
| D-3151 | A write to a socket goes out in pieces of 64 KiB on Windows                               |
| D-3152 | Children on Windows: handles, thread-pool waits, three ways to end one                    |
| D-3153 | Console events interrupt a program on Windows                                             |
| D-3154 | The tests find Unix's tools in Git for Windows                                            |
| D-3155 | The store of git packages on Windows lists its executable files                           |
| D-3156 | Paths without `\\?\` on Windows                                                           |
| D-3157 | CP1 does not stop the Windows lane                                                        |
| D-3158 | The runtime gives Windows `arc4random_uniform`                                            |
| D-3159 | JavaScript on Windows                                                                     |
| D-3160 | COFF objects: a COMDAT per definition, and tagged entries between two marks               |
| D-3161 | mimalloc names no C runtime on Windows, and nothing of the C++ library                    |
| D-3162 | `bcrypt.lib` is the eighth library of a link for Windows                                  |
| D-3163 | `cheby build` on Windows links with `lld` alone, and names the file `.exe`                |
| D-3164 | E0053 on Windows asks the DLLs behind the libraries of the link                           |
| D-3165 | `CHEBY_WINDOWS_LIBS` names fetched libraries, for the tests and CI                        |
| D-3166 | The C compiler's line on Windows, `clang-cl` or `cl`                                      |
| D-3167 | A package's DLL exports names from a list                                                 |
| D-3168 | Files of loaded DLLs stay                                                                 |
| D-3169 | The tests of C code find Visual Studio, and SQLite is Windows's own                       |
| D-3170 | Windows on aarch64 runs programs: its switch, the stubs, and Armv8.0                      |
| D-3171 | The cache's owner and access list on Windows                                              |
| D-3172 | Sweeps of temporary directories on Windows                                                |
| D-3180 | L4: `lld` is the only linker; a development `cheby` uses the toolchain's `rust-lld`       |
| D-3181 | L4: a link with C code takes the host's own libraries, where `cc` says they are           |
| D-3182 | L4: the shared library of a package's C code is linked by `lld` too                       |
| D-3183 | L5: every `cheby` generates code for the five platforms, each with its own runtime ID     |
| D-3184 | L5: `CHEBY_PACKS` names the other platforms' runtime archives until L6                    |
| D-3185 | L5: the functions of glibc are a pinned list, the same on every host                      |
| D-3186 | L5: what a build for another platform refuses, and when                                   |
| D-3187 | L5: CI runs 001 on Linux arm64 and macOS, built on Linux x86-64                           |
| D-3200 | A blocking-pool job goes to the thread that became idle last, in a seat of its own        |
| D-3201 | The scheduler's model checks the code with `Fix`; only the limit checks go without it     |
| D-3230 | TLC pinned at 1.7.4, whose files do not change                                            |
| D-3188 | `cargo xtask lld` builds with Visual Studio's tools on Windows, each named by path        |
| D-3189 | `release.yml` has a dry run from any branch that publishes nothing                        |
| D-3190 | L6: a pack is a release asset with a platform's runtime archive and its notices           |
| D-3191 | L6: a released `cheby` holds the sums of its own five packs                               |
| D-3192 | L6: a build fetches a missing pack from its own release, once                             |
| D-3193 | L6: tests fetch packs by a `file:` URL, and the release's smoke test fetches real ones    |
| D-3194 | Z3 for Windows is built by Visual Studio's tools; its machine and imports are checked     |
| D-3195 | A second build of a version of Z3 is the release `z3-<version>-2`, published by hand      |
| D-3196 | A2: every example also runs in the release profile, on the JIT and as an executable       |
| D-3197 | A2: `@cross` trials build on each host for each platform and run there, by an artifact    |
| D-3210 | D4: code for Windows has unwind data, which code records hold                             |
| D-3211 | D4: every Windows executable gets a PDB beside it, with lines, or full debug info when asked |
| D-3212 | D4: the CodeView of a function is in the function's group, and rows have no columns       |
| D-3213 | D4: `lld-link` runs on relative names, and the runtime archive's own CodeView is left out |
| D-3214 | D4: the runtime's assembly stubs describe their frames to Windows                         |
| D-3215 | D5: numbers have built-in types in CodeView, and other values a structure with their name |
| D-3217 | D6: one type, `cheby_value`, lies between a uniform word and its Cheby type               |
| D-3218 | D6: one Python file reads the values from memory for GDB and LLDB, with a table of names  |
| D-3219 | D6: natvis shows a small value whole and unfolds a larger one                             |
| D-3220 | D6: an executable with full debug info brings its formatters                              |
| D-3221 | D6: `cheby debugger-script` prints the formatters                                         |
| D-3222 | One pass strips the runtime archive for Windows, in `cargo xtask dist` and at a link     |
| D-3223 | D7: each debugger steps through example 012 and prints a string, a list and a record      |
| D-3224 | D7: a missing debugger fails a test in CI, which installs GDB and LLDB on Linux           |
| D-3225 | One variable has a budget of values and characters in GDB and LLDB                       |
| D-3226 | In natvis the walk of a list's tree ends on a node that names itself                      |
| D-3227 | A local that is a constant has the constant for its place in debug info                   |
| D-3228 | In debug code a named value is computed at its `let`, not inside a later branch           |
| D-3260 | A line keeps an entry for each of its stretches; a setting of `cdb` resolves breakpoints  |
| D-3240 | W15: Windows releases are `.tar.gz` archives; `cheby.exe` has the C runtime in it         |
| D-3241 | W15: debug sections leave the Windows archive; `dist` fails on a build machine's path     |
| D-3242 | W15: `install.ps1` installs into `.cheby\bin` and adds it to the user's `PATH`            |
| D-3243 | W15: on Windows `cheby self update` renames the running binary and deletes it later       |
| D-3244 | W15: the smoke test on Windows, with no compiler in reach; links wait for the terms       |
| D-3235 | A night that failed stays red when it is started again                                    |
| D-3234 | A pause of more than three days ends the row of green nights                              |
| D-3233 | `cargo xtask nights` counts the green nights in a row on `main`, which the exit reads     |
| D-3232 | CI on Linux and macOS and the release workflow accept Microsoft's terms                   |
| D-3245 | L7: a NaN in a constant image has one bit pattern, whatever processor computed it         |
| D-3246 | L7: `cargo xtask same-bytes` compares hashes of each executable's parts and counts pairs  |
| D-3247 | L7: an executable names `lld` without its version; a macOS signature holds no path        |
| D-3248 | R4: every example in both profiles on JS, and 030's session and tests in release          |
| D-3249 | L7: `check-determinism` passes `--platform` with the host's name in one of two builds     |
| D-3250 | Review: an unboxed `F32` field of a constant has the one NaN too                          |
| D-3251 | Review: `pthread_create` starts a pool thread, which maps nothing after its start         |
| D-3252 | Review: a nightly's packs first, its files by rename, sums and version last, then the tag |
| D-3253 | Review: a pack's 30 days count from the nightly that replaced it, kept in its label       |
| D-3254 | L7: every host writes `lld-link.exe` and the same input names into a PDB                  |
| D-3255 | D4: an executable for Windows holds its PDB's name, so its own name shows in its bytes    |
| D-3256 | L7: what a CI job downloads is outside `target/`, whose cache restores empty directories  |
| D-3257 | L7: CI requires the `@cross` trials, and a summary says why pending tests failed          |
| D-3261 | A constant address in DWARF is counted from the pointer in the module record              |
| D-3258 | L7: an input of `lld-link` has no directory in its name, whose separator is the host's    |
| D-3270 | L7: the comparison of executables takes a PDB apart and prints the names that differ      |
| D-3271 | L7: the list of modules of a PDB is taken apart too, with its numbers in the names        |
| D-3272 | L7: CI allows one difference of the Rust toolchain's `lld`, checksums of no data          |
| D-3273 | L7: a release compares what its five archives build, with nothing allowed to differ       |
| D-3259 | L7: builds with `--debug-info` are compared too, between two paths and between hosts      |
| D-3274 | L7: `check-determinism` compares the JavaScript of each example that runs there           |
| D-3275 | L7: a build without `-o` is compared between hosts, by the names of its files too         |
| D-3276 | L7: a `@cross` build that is only compared has no poisoning checks, as a user's has none  |
| D-3262 | Every integer in natvis asks for its base, since `cdb` prints unsigned ones in base 16    |
| D-3278 | `std::seq` is an opt-in module for lazy sequences; it gates neither M6 nor 1.0            |
| D-3279 | A sequence is a recipe: one element at a time, nothing ahead, and each use runs again     |
| D-3280 | Reads remember their elements, and `seq::remember` makes any sequence do so               |
| D-3281 | The functions of `std::seq`, under the names of `std::list`                               |
| D-3282 | `seq::from_reads` gives `Result` elements and ends after the first `Err`                  |
| D-3284 | A sequence is not compared, hashed, shown or held in a constant                           |
| D-3285 | Sequences are plain data that an end folds; a remembered element is a cell of kind 53     |
| D-3286 | A realistic pipeline takes at most 15% longer over `std::seq` than over `std::list`       |
| D-3287 | No other module of `std` makes sequences, after the gate of D-1824 stopped; supersedes D-3283 |
| D-3288 | Small rules of sequences: cases of properties, W0011, and storing what a read gave        |
| D-3289 | `cheby check`, `run` and `test` take `--watch`, each run a process of its own              |
| D-3290 | A file's time and length say that it changed, so a save without an edit runs again        |
| D-3291 | A run is stopped by SIGTERM or Ctrl-Break, and killed after five seconds                  |
| D-3292 | The crate `notify` tells of changes, with its licence CC0-1.0 accepted for it alone       |
| D-3293 | The screen is cleared between runs on a terminal; elsewhere a note names the file         |
| D-3294 | `std::regex` compiles a pattern in Cheby, and a kernel per target runs it (ADR-0118)      |
| D-3295 | Matching is linear; backreferences and lookaround need `backtracking`, with a step limit  |
| D-3296 | `parse`, `parse_with`, `literal` and `literal_with`, and a record of options              |
| D-3297 | `\d`, `\w` and `\s` are ASCII; `\p{…}` and `ignore_case` follow Unicode                   |
| D-3298 | A `Match` is a record with groups and positions in code points                            |
| D-3299 | The functions of `std::regex`, with the text first                                        |
| D-3300 | `replace` inserts a text, `replace_with` a callback's result, `replace_template` groups   |
| D-3301 | `regex::Error` is opaque, with a position and two predicates; limits of a pattern         |
| D-3302 | What has no meaning in a pattern is an error                                              |
| D-3303 | Rust's `regex` is the reference of the tests, and a dependency of them alone              |
| D-3304 | Small rules of `std::regex`; its kernels run in constants                                 |
| D-3305 | What `std::regex` costs std's first use, 1.08 to 1.10, is accepted                        |

## Open questions

Each open question is answered through a decision-log entry before the task that depends on it starts. Proposals in the milestone files are marked _Proposed_ and are not decisions.

| ID     | Question                                                                                                                               | Needed by | Status                     |
| ------ | -------------------------------------------------------------------------------------------------------------------------------------- | --------- | -------------------------- |
| OQ-P1  | Toolchain basics: Rust version and edition, CI provider and runner matrix                                                              | M0        | D-277                      |
| OQ-P2  | Native value representation: tag scheme, `Int` values outside the tagged range, object header layout, unboxed scalars                  | M1 start  | D-278, D-279               |
| OQ-P3  | CST library: `rowan` or a custom tree tuned for throughput                                                                             | M1 start  | D-280                      |
| OQ-P4  | Hash function for `Map`/`Set` and the seeded hasher used by hashing (D-093)                                                            | M1        | D-281                      |
| OQ-P5  | What `cheby build` does before AOT exists                                                                                              | M1        | D-282                      |
| OQ-P6  | How panics end a REPL entry in M1, before unwinding exists                                                                             | M1        | D-283, superseded by D-712 |
| OQ-P7  | Fiber context switch: own assembly per platform or a crate such as `corosensei`                                                        | M2        | D-676                      |
| OQ-P8  | IO poller: `mio`, a custom poller, and whether io_uring is used in v1                                                                  | M2        | D-680                      |
| OQ-P9  | How a package supplies native foreign code (C sources, static libraries, build scripts) to be linked, needed by example 020. Spec gap. | M3        | D-940                      |
| OQ-P10 | Whether the D-247 throughput budget holds, checked against M1 measurements                                                             | M1 exit   | D-644                      |
| OQ-P11 | Whether the D-247 latency budget, from a one-function edit to `main` running, holds with the M3 cache                                  | M3 exit   | D-1315                     |
| OQ-P12 | Whether the release-to-debug ratio of D-267 holds                                                                                      | M6        | D-2665, provisionally      |
| OQ-P13 | The factor by which a Cheby collection may be slower than a Rust kernel before it moves (D-274, D-336)                                 | M2 exit   | D-854, D-855               |
| OQ-P14 | File IO, standard input and `std::env` on JS hosts, including hosts without a process such as browsers (OQ-io-3, OQ-env-1)             | M4 start  | D-2273, D-2274, D-2275     |
| OQ-P15 | How tests run on JS: a JS form of `cheby test`, its flags and the failure file there (D-1846)                                          | M4, 4.3   | D-2260, D-2262, D-2263     |
