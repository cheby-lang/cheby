# Standard-library workstream

The standard library is specified in `docs/stdlib/`, one file per module (D-204, D-220), and implemented in `std/`. Both run as a workstream parallel to the compiler milestones, in tiers. A tier's spec is written and reviewed before the milestone that needs it starts, and implemented during that milestone (D-276).

## 1. How modules are implemented

Data-structure and text kernels live in the runtime: Rust in `cheby_runtime` for native, hand-written ES modules in `std/` for JS. They are exposed to Cheby as `@external` functions. Everything that can be written over those kernels, such as `map`, `fold`, `filter`, `join` and the `Result` and `Option` helpers, is written in Cheby (D-274):

```cheby
// std/list.cheby
@external(native, "cheby_list_append")
@external(js, "./list.mjs", "append")
pub fn append<T>(xs: List<T>, other: List<T>) -> List<T>

pub fn flatten<T>(lists: List<List<T>>) -> List<T> {
  fold(lists, [], append)
}
```

- Every kernel is bound as `@external(native, "cheby_<module>_<function>")` and `@external(js, "./<module>.mjs", "<function>")`. Each numeric module has its own kernels, one symbol per type. No native kernel calls a Cheby closure. `map::upsert` (D-3117), `list::sort_with` (D-1448) and the four private updates of `std::heap` (D-1613) are intrinsics, which call it from generated code (D-1787, D-3115), and every other function that takes a closure is written in Cheby over kernels. This includes the functions of `std::fiber` and `std::selector` that take functions: they are written in Cheby over private runtime operations, `@std_context` kernels and the `scope_run` intrinsic, none of which calls a closure (D-675, D-692, D-693). `list::push` and `list::prepend` are intrinsics too: each is bound to a `cheby_rt_std_list_` name that no runtime symbol has, and its body is the runtime helper that takes both arguments over (D-1758). `std::io`'s kernels return errors as a kind code and the operating system's message, from which `std::io` builds its opaque `Error` (D-484). The kinds are 1 for not found, 2 for permission denied (`EACCES` and `EPERM`), 3 for invalid UTF-8 read from a file or standard input, and 0 for every other failure, never a raw operating-system code. The message is the operating system's text without Rust's ` (os error N)` suffix, Rust's own text for a failure without an operating-system code, and `invalid UTF-8` for kind 3. A kernel passes a message for every kind, and `std::io` drops it for kinds 1 to 3 (D-345, D-573). Tier 3 continues the numbering with kinds 4 to 13, each with a predicate and a fixed text in `std::io`, from `is_already_exists` to `is_invalid_input`, and gives a path with U+0000 kind 13 in `std::io`'s whole-file functions too (D-981).
- Kernels follow the native FFI ownership convention (D-187), and update in place when the argument's count is one, so they reuse memory even before Perceus exists (D-525). An argument that is the same object as another argument is never updated in place (D-563). [`string.md`](../stdlib/string.md) lists the `std::string` kernels that update in place and those that return their argument itself (D-577).
- Kernels never grow the stack with the input size, on either target (D-094).
- Each kernel was reviewed in M6, once Perceus reuse (M2) and release-mode specialization (M6) were measured. A kernel whose Cheby version is within the factor 1.5 of it moved to Cheby, read under Perceus (D-855), in debug and release and on both targets (D-3110, D-3111). [`kernels.md`](../perf/kernels.md) has the verdicts, and a new kernel is held to the same rules. A move is a normal change, because the API does not change.
- `std` may use private runtime operations that user code cannot name. An `@external` function marked with the std-only attribute `@std_context` receives the running fiber's context as its first argument, and may suspend, raise, use fiber state or start fibers. The tier-2 runtime kernels and the io kernels that may suspend carry it (D-692). A std external whose native symbol is in the compiler's fixed table of `cheby_rt_` intrinsics gets a compiler-generated body instead of a foreign call. M2 has one, `scope_run`, which opens a scope, calls its body and closes the scope with no Cheby call in between (D-693, ADR-0060). Later intrinsics, such as raw array access for kernels written in Cheby, join the same table.

## 2. Tiers

The tiers are seeded from what the examples use. The function lists are the examples' current calls, which the spec must define or rename. A rename updates the examples in the same change.

### Tier 1: before M1

Drafted in [`docs/stdlib/`](../stdlib/README.md) (D-294 to D-352). The drafts marked their remaining gaps as `OQ-<module>-<n>` (D-352), settled by D-353 to D-409, except OQ-io-3 and OQ-env-1, which were deferred to tier 3 as OQ-P14 and are settled by D-2274.

| Module               | Spec file                                      | Contents                                                                                                                                                                                                                                                     |
| -------------------- | ---------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `std::time`          | [`time.md`](../stdlib/time.md)                 | `Timestamp` for the wall clock, the monotonic readers `monotonic`, `elapsed` and `until`, RFC 3339 text in UTC, `sleep` and `sleep_until` on the timer heap (D-1018 to D-1021, D-1057, D-1058)                                                               |
| `std::time::instant` | [`time/instant.md`](../stdlib/time/instant.md) | `Instant` and its pure functions `from_origin`, `add`, `compare` and `between` (D-1057)                                                                                                                                                                      |
| `std::net`           | [`net.md`](../stdlib/net.md)                   | TCP only: `Listener`, `Connection`, `listen`, `local_port`, `accept`, `connect`, `read_bytes`, `write_bytes`, `shutdown_write`, `close`, `close_listener`, on the poller (D-042, D-984, D-998 to D-1002, D-1062, D-1063)                                     |
| `std::file`          | [`file.md`](../stdlib/file.md)                 | `open`, `create`, `append` and `create_new`, their scoped forms such as `use f <- file::with_open(path)`, unbuffered writes, read-ahead, directories, `with_temp_dir`, `remove_dir_all`, the standard-stream handles (D-101, D-992 to D-997, D-1066, D-1071) |
| `std::http`          | [`http.md`](../stdlib/http.md)                 | `get`, `send`, `serve`, `serve_on`, `header`, `request_header`, `with_header`, `add_header`, `method_name`, `json`, `text`, used by examples 030 and 031; an HTTPS client (D-1003 to D-1017, D-1052, D-1074)                                                 |
| `std::url`           | [`url.md`](../stdlib/url.md)                   | `encode_query`, `decode_query`, `encode_segment` and `decode_segment`, in Cheby (D-1069, D-1070)                                                                                                                                                             |
| `std::base64`        | [`base64.md`](../stdlib/base64.md)             | `encode`, `url_encode`, `decode` and `url_decode`, strict, in Cheby (D-1089)                                                                                                                                                                                 |
| `std::hex`           | [`hex.md`](../stdlib/hex.md)                   | `encode` and `decode`, strict, in Cheby (D-1089)                                                                                                                                                                                                             |
| `std::process`       | [`process.md`](../stdlib/process.md)           | `exit` and `until_interrupted`; `Command` and its builders, `run`, `output`, and `with_child` with pipes on the poller (D-1022, D-1023, D-1073, D-1907 to D-1920)                                                                                            |

The sorted, insertion-ordered and multimap collections are written in Cheby, with no runtime kernels (D-336, D-338). They were not shipped at M1 exit, so importing them was E0038 (D-480). M2 ships all seven in its workstream 2.9 and benchmarks them against Rust trees once with naive reference counting and again with Perceus (D-664). The naive reading is committed as `bench/runtime/baseline-collections.json` (D-854). Under Perceus each takes 0.48 to 0.96 times the time of a persistent Rust tree with the same algorithm, within D-855's factor of 1.5, so none moves to a kernel, and OQ-P13 is settled. M6 measured them again (D-336): 0.25 to 1.27 times, on another machine, so all seven stay in Cheby (D-3100, [the reading](../perf/m6-readings.md)).

`std::json` is the largest module and the only one written almost entirely in Cheby. If its spec is late, example 011 moves to the M2 exit list rather than delaying M1.

### Tier 2: before M2

Drafted in [`docs/stdlib/`](../stdlib/README.md#tier-2) (D-645 to D-675). It fixes the provisional names of D-174 and D-199 (D-646).

| Module          | Spec file                              | Names the examples use                                                                        |
| --------------- | -------------------------------------- | --------------------------------------------------------------------------------------------- |
| `std::fiber`    | [`fiber.md`](../stdlib/fiber.md)       | `scope`, `spawn`, `spawn_detached`, `join`, `timeout`, `message`, `Scope`, `Panic`, `Timeout` |
| `std::channel`  | [`channel.md`](../stdlib/channel.md)   | `new`, `send`, `receive`, `Sender`, `Receiver`                                                |
| `std::selector` | [`selector.md`](../stdlib/selector.md) | `new`, `receive`, `after`, `select`                                                           |
| `std::duration` | [`duration.md`](../stdlib/duration.md) | `Duration`, `seconds`, `milliseconds`                                                         |
| `std::random`   | [`random.md`](../stdlib/random.md)     | `int_between`                                                                                 |
| `std::runtime`  | [`runtime.md`](../stdlib/runtime.md)   | none; the scheduler's thread count (D-175)                                                    |

`random::between` is not a tier-2 name: it is the function of example 010's own module `guess_number::random` (D-229). Seeding is `random::from_seed`, which threads a `Generator` through calls (D-653). If the tier-2 spec renames anything the examples use, spec chapter 10 and the examples are updated in the same change.

Each tier-2 kernel and intrinsic has a JS binding, and the `.mjs` files came with M4's JS runtime, as for tier 1 (D-450, D-661).

### Tier 3: before M3 and M4

Drafted in [`docs/stdlib/`](../stdlib/README.md) and logged as D-981 to D-1024 in the [M3 design](../decisions/LOG.md#2026-10-21-m3-design) session. The native side is implemented in M3, in this order, each step with its tests: `std::time`; the poller's socket seam with `std::net`; `std::file`; `std::http`'s client, which unblocks 031, with TLS last; `std::http`'s server; `std::process` (D-987). Each `std::io` predicate lands with the first function that can cause its kind. When tier 3 ships, the only planned std module left is tier 4's `std::context`, which E0038's probes import, and a unit test with a made-up planned module keeps E0038 tested whatever the list holds (D-989, D-1295, D-1296). Since `std::log` shipped on native, no module is planned, and E0038's probes use the made-up module `unshipped_probe` (D-1633).

| Module         | Spec file                            | Contents                                                                                                                                                                       |
| -------------- | ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `std::time`    | [`time.md`](../stdlib/time.md)       | `Timestamp` for the wall clock and `Instant` for the monotonic clock, RFC 3339 text in UTC, `sleep` on the timer heap (D-1018 to D-1021)                                       |
| `std::net`     | [`net.md`](../stdlib/net.md)         | TCP only: `Listener`, `Connection`, `listen`, `local_port`, `accept`, `connect`, `read`, `write`, `shutdown_write`, on the poller (D-042, D-984, D-998 to D-1002)              |
| `std::file`    | [`file.md`](../stdlib/file.md)       | `open`, `create` and `append`, their scoped forms such as `use f <- file::with_open(path)`, unbuffered writes, read-ahead, directories (D-101, D-992 to D-997)                 |
| `std::http`    | [`http.md`](../stdlib/http.md)       | `get`, `send`, `serve`, `serve_on`, `header`, `request_header`, `with_header`, `method_name`, `json`, `text`, used by examples 030 and 031; an HTTPS client (D-1003 to D-1017) |
| `std::process` | [`process.md`](../stdlib/process.md) | `exit` and `until_interrupted`; `Command` and its builders, `run`, `output`, and `with_child` with pipes on the poller (D-1022, D-1023, D-1073, D-1907 to D-1920)              |

- Every public tier-3 function is Cheby over private kernels named `sys_<name>`, and no kernel calls a Cheby closure (D-985). `std::http` is Cheby over `std::net`, with kernels only for parsing heads and for TLS (D-1003, ADR-0066).
- `file::File`, `net::Listener` and `net::Connection` are handles whose drop functions the runtime supplies, runtime kinds 45 to 47 (D-982), and so are `process::Child`, `process::Reader` and `process::Writer`, kinds 49 to 51 (D-1919). File work, name lookup and the start of a child run on the blocking pool, sockets, children and their pipes wait on the poller, and `time::sleep` on the timer heap (D-983, D-1916).
- No tier-3 kernel joins the kernels that constants may call. `std::time`'s pure functions and `std::http`'s builders and accessors run in constants (D-991). Tier 3 adds nothing to `std::env` (D-988).
- Std's own tests of `std::net` and `std::http` run over loopback with ports the operating system chooses (D-990).

Tier 3 also covers the JS side of every earlier module: the `.mjs` kernels, and IO through the host's asynchronous APIs with `@async` (D-188). The `.mjs` files came in M4 (D-986). What file IO, standard input and `std::env` do on JS hosts, including those without a process such as browsers, was OQ-P14 (OQ-io-3, OQ-env-1), settled by D-2273 to D-2275: files and output are synchronous on Node and Bun, standard input is `@async`, a browser fails what it lacks with `io::is_unsupported`, and Node and Bun run `std::http`'s own code over sockets.

### Tier 4: before M4

Drafted in [`docs/stdlib/`](../stdlib/README.md) and logged as D-1044 to D-1049 in the [Scoped context values](../decisions/LOG.md#2026-10-23-scoped-context-values) session, and as D-1563 to D-1577 in the session [`std::context` before it is built](../decisions/LOG.md#2026-11-14-stdcontext-before-it-is-built). It is implemented in M4 as workstream 4.6 of [m4-js.md](m4-js.md), on native first and on JS with the JS runtime (D-1049, D-1563). Both sides are implemented: `std::context`, the clocks in context and the seeded streams ship, their page tests run, and example 033 passes. The gaps found before the code are settled as D-1578 to D-1602 in the session [std::context, gaps found before the code](../decisions/LOG.md#2026-11-15-stdcontext-gaps-found-before-the-code).

| Module          | Spec file                              | Contents                                                                                                                                                 |
| --------------- | -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `std::context`  | [`context.md`](../stdlib/context.md)   | `Key<T>`, `key`, `key_without_default`, `get`, `provide`, and `Context`, `capture`, `with`, `empty`; a spawn copies the context (D-1044, D-1045, D-1566) |
| `std::filepath` | [`filepath.md`](../stdlib/filepath.md) | lexical paths with both separators and drive and UNC roots on every platform, `child`, and `env::current_dir` beside it in `std::env` (D-1432 to D-1441) |
| `std::function` | [`function.md`](../stdlib/function.md) | `iterate` and `fixpoint`, Cheby with no kernels (D-1611)                                                                                                 |
| `std::gen`      | [`gen.md`](../stdlib/gen.md)           | `Generator<T>`, the combinators, `sample`, the built-in types' generators; area modules for other types; Cheby, shipped (D-1802, D-1823, D-2016)         |
| `std::heap`     | [`heap.md`](../stdlib/heap.md)         | `Heap<T>`, a binary heap over native kernels that compare natively where the element's `compare` is built in (D-1612, D-1613)                            |
| `std::log`      | [`log.md`](../stdlib/log.md)           | levels, records with the place of their call, fields, the logger in context, text and JSON lines, `capture`; Cheby with no kernels (D-1614 to D-1635)    |
| `std::property` | [`property.md`](../stdlib/property.md) | properties, `draw`, `assume`, `label`, settings, reports and replay, controlled cases, `Machine`, the network; four waves shipped (D-1800 to D-1849)     |
| `std::secret`   | [`secret.md`](../stdlib/secret.md)     | `Secret<T>`, `new`, `expose`, `map` and `show`; a value that prints as `<redacted>`; Cheby with no kernels (D-1901 to D-1906)                            |
| `std::bigint`   | [`bigint.md`](../stdlib/bigint.md)     | `BigInt`, integers of any size: `Small(Int)` within ±(2⁵³−1), else limbs in `Bytes`, over native kernels; `Rem` makes `%` work (D-2103 to D-2113)        |
| `std::uuid`     | [`uuid.md`](../stdlib/uuid.md)         | `Uuid`, `v4`, `v7` with the clock in context, four text forms, bytes, `version`, `timestamp`, JSON; Cheby with no kernels (D-2124 to D-2129)             |
| `std::seq`      | [`seq.md`](../stdlib/seq.md)           | `Seq<T>`, lazy sequences that an end folds; `from_reads` and `remember` keep elements in cells of kind 53; no other module imports it (D-3278 to D-3288) |
| `std::digest`   | [`digest.md`](../stdlib/digest.md)     | `Algorithm`, `hash`, `hmac`, a `Hasher` value, constant-time `equal`, `crc32`; kernels over `ring` that run in constants (D-2130 to D-2136)              |
| `std::regex`    | [`regex.md`](../stdlib/regex.md)       | `Regex`, patterns compiled in Cheby to a program that a kernel per target runs in linear time; `backtracking` allows more (D-3294 to D-3305)             |

- Tier 4 also changes earlier modules: `std::time`'s `Clock`, its key `clock` and the builders `system_clock`, `fixed_clock`, `custom_clock` and `instant_at`, which D-1057 renames `instant::from_origin` (D-1047), and the readers `now_on` and `monotonic_on` (D-1570); `std::random`'s `with_generator` and the seeded stream that its host functions draw from (D-1048); and the spawns of `std::fiber` (D-1044).
- `key` and `key_without_default` run in constants, and only as a constant's whole initializer. Every other mention of them in an expression is a compile error, E0080, and the std-only attribute `@std_initializer` marks them (D-1565, D-1581, D-1589, D-1599). A key whose default value holds a function, a `dyn` value or a handle is E0081 when the constant is evaluated (D-1578, D-1600). `get`, `provide`, `capture`, `with` and `empty` are E0077 in a constant (D-1045, D-1566).
- `std::log` is specified in the session [`std::log`](../decisions/LOG.md#2026-11-17-stdlog) and implemented on native in `std/log.cheby`, with its page's tests. Since it shipped, no std module was planned (D-1633), until D-1846 planned `std::gen` and `std::property`. Its sixteen log functions carry the std-only attribute `@std_call_site`, through which the compiler passes the place of each call (D-1628, ADR-0081). The log functions, `with_fields` and `capture` are E0077 in a constant (D-1634). It is built in four steps on branch `std_log` (D-1635).
- `std::gen` and `std::property` are specified in the session [Property testing](../decisions/LOG.md#2026-11-22-property-testing) and built as workstream 4.10 of [m4-js.md](m4-js.md), in four waves, on native first (D-1846, D-1847). Both ship in wave 1, so neither is a planned module (D-1988). All four waves are implemented on native: the library and the runner, controlled cases, machines (D-1844, D-1845), and the simulated network (D-1842, D-1843, D-2215). `std::gen` holds the generators of the built-in types, its five area modules, such as `std::gen::clock`, those of std's other data types, and no std module imports them except `std::property`, which imports `std::gen` alone, and the area modules (D-2016, D-2018). Every function of `std::property` is E0077 in a constant, `gen::sample` runs in one, and no constant can hold a `Generator` or a `Machine` (E0068, D-1977). `std::process`'s data has `system::process_status` and `system::process_output`, and `std::secret` no generator (D-1972, D-2016).

## 3. Done criteria for a module

A module is done when:

1. its spec file in `docs/stdlib/` is reviewed and its decisions are in the log,
2. it is implemented on every target whose milestone has started,
3. every function has a doc comment with at least one example, which `cheby test` runs from M5 on (D-197),
4. it has unit tests in `test` blocks next to its code in `std/`, which user builds skip (D-479) and `cargo xtask test-std` runs (D-542), among them every test of its spec file, in its own module or in one that imports it, with every helper item named by a written path (D-630, D-631), and kernel property tests where it has kernels ([testing.md](testing.md#3-unit-and-property-tests)),
5. `cheby doc` output matches the spec file module by module (D-220), checked from M5 on.
