# Feature ideas, ranked

Status: **ideas, not decisions**. Written on 2026-12-12 from the plan files, the open items of the decision log and a review of what the language and std lack. A feature here changes nothing until its decision-log entry exists, and a language change needs one before the spec, the examples or the compiler move (AGENTS.md, "Source of truth").

## How the list is ranked

Each feature is weighed by four things, in this order:

1. Whether it is on the path to v1, or work in flight that decays while it waits.
2. How many programs or users it helps, and how often.
3. Its size, from S (days) to XL (a milestone).
4. Whether it waits on another feature.

Rank 1 is the next thing to start. Within a group, a lower rank goes first. Sizes are rough. "Design first" says whether a design session with log entries comes before code; "planned" means the plan files already hold that design, and "Done" that the feature is built, with the decision to start reading from.

## Now

| Rank | Feature                                                                                                                                                              | Area      | Size | Design first | Depends on       | Why this rank                                                                                                             |
| ---- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------- | ---- | ------------ | ---------------- | ------------------------------------------------------------------------------------------------------------------------- |
| 1    | Property testing, waves 3 and 4, then merge                                                                                                                          | Testing   | M    | Done, D-1832 | Nothing          | In flight; the `property` branch drifts further from `main` each week                                                     |
| 2    | JS backend: emitter, suspension analysis, JS runtime, cross-target tests (M4 4.1 to 4.4), with bare ES module names in `@external(js, …)` passed through to the host | Milestone | XL   | Done, D-2252 | Nothing          | The critical path to v1; every new std module adds `.mjs` work to its exit list                                           |
| 3    | Tail calls modulo cons                                                                                                                                               | Compiler  | M    | Done, D-2244 | Nothing          | Recursion that builds a list or tree runs in constant stack; the main friction of a language with no loops (D-002, D-015) |
| 4    | LSP memory marks (W15, W16) and checkpoint 3                                                                                                                         | Tooling   | M    | Done, D-2436 | Nothing          | Reuse lens, `tail` marks and ownership hover; no other editor shows these                                                 |
| 5    | Deterministic simulation testing: a seeded scheduler under `cheby test`                                                                                              | Testing   | L    | Done, D-1832 | Property testing | Turns races in fiber code into failures that replay; seeded streams and fixed clocks already exist (D-1047, D-1048)       |
| 6    | `cheby doc` HTML and doc examples run as tests                                                                                                                       | Tooling   | M    | Done, D-2437 | Nothing          | Two M5 exit criteria; checks every std doc example                                                                        |
| 7    | Decide `memo::fix` with this year's Advent of Code cases                                                                                                             | Std       | S    | Yes          | Nothing          | The note said "reconsider after AoC 2026"; the evidence is fresh now                                                      |

## Next

| Rank | Feature                                                                                | Area         | Size | Design first | Depends on   | Why this rank                                                                       |
| ---- | -------------------------------------------------------------------------------------- | ------------ | ---- | ------------ | ------------ | ----------------------------------------------------------------------------------- |
| 8    | `std::regex`, one engine with the same results on both targets                         | Std          | L    | Yes          | Nothing      | No regex in std; scripts and text parsing need it                                   |
| 9    | Command-line flag parsing                                                              | Std          | M    | Yes          | Nothing      | `std::env` has only `args`; every CLI tool parses flags by hand                     |
| 10   | Pre-filled std cache in the release archive                                            | Distribution | M    | Partly       | Nothing      | Removes the slow first run every new user hits (D-980)                              |
| 11   | Rest of the LSP: JSON code action (W14), further features (W17), Zed (W18), exit (W19) | Tooling      | L    | Done, D-2436 | Memory marks | Finishes the M5 server slices                                                       |
| 12   | `std::json` redesign: decoders in one pass, encoders that write                        | Std          | M    | Yes          | Nothing      | The largest speed gain left in the comparison (`json_roundtrip`)                    |
| 13   | Detect partial deadlocks and leaked fibers                                             | Runtime      | M    | Yes          | Nothing      | Only a global deadlock is caught today (D-724, D-857)                               |
| 14   | `cheby run --watch` and `cheby test --watch`                                           | Tooling      | S    | Partly       | Nothing      | The cache already makes reruns cheap                                                |
| 15   | `cheby test --coverage`                                                                | Tooling      | M    | Yes          | Nothing      | Line coverage from the line tables the compiler already writes                      |
| 16   | Profiler: `cheby run --profile` and flame graphs                                       | Tooling      | M    | Yes          | Nothing      | Users cannot find their own hot spots; `CHEBY_RT_STATS` has counters only           |
| 17   | Format specs in interpolation, such as width and precision                             | Language     | S    | Yes          | Nothing      | Tables and fixed-point output without helper calls; touches grammar and tree-sitter |
| 18   | A benchmark of LLMs writing Cheby                                                      | Agents       | M    | Partly       | Nothing      | Measures whether the guide and helps cut agents' mistakes                           |
| 19   | Time zones and local time                                                              | Std          | L    | Yes          | Nothing      | `time.md` leaves them out; calendars and local logs need them                       |
| 20   | `std::seq`, lazy sequences                                                             | Std          | M    | Yes, paused  | Nothing      | Pipelines that build no list per stage; two answers already given                   |

## Later, before v1

| Rank | Feature                                                                                                                                                | Area      | Size | Design first | Depends on       | Why this rank                                                                                                                       |
| ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------ | --------- | ---- | ------------ | ---------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| 21   | Rust foreign code in packages: a package calls Rust crates through `@external`, built by cargo and linked in                                           | Interop   | L    | Yes          | Nothing          | Opens the crates ecosystem to packages; today a package carries only C code (D-1306); native only, as a package may declare (D-190) |
| 22   | npm packages on JS: npm dependencies in `cheby.toml`, written to `package.json` and installed by `cheby fetch`; later, bindings generated from `.d.ts` | Interop   | M    | Yes          | JS backend       | npm is the JS ecosystem; `@async` and generic externals already fit (D-186); a package with npm dependencies is JS-only (D-190)     |
| 23   | One command or MCP server for agents: check, test and doc lookup as JSON                                                                               | Agents    | S    | Partly       | Nothing          | Builds on `--format json` and the `claude-cheby` plugin                                                                             |
| 24   | Snapshot tests with `--bless` for users                                                                                                                | Testing   | S    | Yes          | Nothing          | The repository's harnesses work this way; users cannot                                                                              |
| 25   | Benchmark blocks beside `test` blocks                                                                                                                  | Tooling   | M    | Yes          | Nothing          | Users can measure their own code                                                                                                    |
| 26   | TOML and CSV                                                                                                                                           | Std       | M    | Yes          | Nothing          | Config and data files; JSON is the only format                                                                                      |
| 27   | Structured failures in `cheby test --format json`                                                                                                      | Tooling   | S    | Partly       | Nothing          | Kind, location and backtrace as keys (D-1946)                                                                                       |
| 28   | `cheby check --fix --dry-run`                                                                                                                          | Tooling   | S    | No           | Nothing          | Lists what `--fix` would change (D-1945)                                                                                            |
| 29   | `cheby build FILE`, and single files that import neighbours or dependencies                                                                            | Tooling   | S    | Yes          | Nothing          | Open since D-1949                                                                                                                   |
| 30   | BigInt: text conversion below quadratic, division by zero at the caller                                                                                | Std       | S    | No           | Nothing          | Known gaps of D-2111                                                                                                                |
| 31   | `cheby doc <path>` lists satisfied interfaces; search by type                                                                                          | Tooling   | S    | Partly       | Nothing          | Open since D-1947                                                                                                                   |
| 32   | REPL: completion, history search, `:type`, `:doc`                                                                                                      | Tooling   | M    | Partly       | Nothing          | Faster exploration through the LSP machinery                                                                                        |
| 33   | Actors and supervision as a library                                                                                                                    | Std       | M    | Yes          | Nothing          | D-013 promises it on top of channels                                                                                                |
| 34   | Language tour for people                                                                                                                               | Docs      | M    | No           | Playground       | A tutorial does not exist; it runs in the playground (D-2447, D-2449)                                                               |
| 35   | Package index with `cheby doc` pages                                                                                                                   | Ecosystem | M    | Yes          | `cheby doc` HTML | Lets people find packages                                                                                                           |
| 36   | Public benchmark pages from `../cheby-compare`                                                                                                         | Ecosystem | S    | No           | Nothing          | Shows the numbers already measured                                                                                                  |
| 37   | Browser playground                                                                                                                                     | Ecosystem | L    | Done, D-2447 | JS backend       | The cheapest way to try Cheby; a spike runs check, build and LSP in Chromium                                                        |

## M6 and v1 polish

| Rank | Feature                                                       | Area      | Size | Design first    | Depends on       | Why this rank                                       |
| ---- | ------------------------------------------------------------- | --------- | ---- | --------------- | ---------------- | --------------------------------------------------- |
| 38   | Windows: executables, fibers, `install.ps1`                   | Platforms | XL   | Partly, planned | M4               | A whole platform; M6 workstream 6.2                 |
| 39   | Full debug info, stepping in lldb and gdb                     | Tooling   | L    | Partly, planned | Nothing          | Only line tables today (D-1771)                     |
| 40   | Equality, hashing and printing generated per type             | Compiler  | M    | Planned         | Nothing          | Speed in map- and set-heavy code (D-252)            |
| 41   | Release records for a package's own modules                   | Compiler  | M    | Planned         | Nothing          | Incremental release builds                          |
| 42   | Checked in-place annotation, as Koka's `fip`                  | Language  | M    | Yes             | Memory marks     | Guarantees reuse that the marks only show           |
| 43   | Capabilities: a package declares network, file or process use | Packages  | L    | Yes             | Nothing          | Supply-chain safety; hard to add after 1.0 (D-075)  |
| 44   | Rewrites for breaking changes, as `go fix`                    | Tooling   | M    | Yes             | Nothing          | Each change before 1.0 ships with a `--fix` rewrite |
| 45   | Unicode normalization of strings                              | Std       | S    | Yes             | Nothing          | Only path normalization exists                      |
| 46   | Compression: gzip and deflate                                 | Std       | M    | Yes             | Nothing          | Fits beside `std::digest` and `std::base64`         |
| 47   | Metrics and tracing beside `std::log`                         | Std       | M    | Yes             | Nothing          | Services need them                                  |
| 48   | WebSocket, HTTP/2 and a TLS server                            | Std       | L    | Yes             | Nothing          | The server speaks HTTP/1.1 only                     |
| 49   | Bindings generated from a C header                            | Interop   | M    | Yes             | Nothing          | Each `@external` is written by hand                 |
| 50   | SQLite package outside std                                    | Ecosystem | M    | No              | Bindings         | Tests foreign code from packages                    |
| 51   | Embedding Cheby in a Rust or C host                           | Interop   | L    | Yes             | Nothing          | `cheby.h` is a stub (D-1196)                        |
| 52   | Mutation testing                                              | Testing   | M    | Yes             | Property testing | Grades a test suite                                 |

## After 1.0

| Rank | Feature                            | Area     | Size | Design first | Depends on | Why this rank                                                                                                                                                |
| ---- | ---------------------------------- | -------- | ---- | ------------ | ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 53   | Named or default arguments         | Language | L    | Yes          | Nothing    | Record updates cover most uses; worth an explicit yes or no                                                                                                  |
| 54   | WebAssembly backend                | Targets  | XL   | Yes          | JS backend | A third backend; Cranelift cannot emit wasm                                                                                                                  |
| 55   | Units of measure, refinement types | Language | XL   | Yes          | Nothing    | Research-sized                                                                                                                                               |
| 56   | Exported functions for JS code     | Interop  | L    | Yes          | JS backend | A JS build is a program in v1 (D-2253, ADR-0091). It has TypeScript declarations of `run` and `cheby:ffi` only (D-2297); exported functions would add theirs |
| 57   | The playground site in Cheby       | Interop  | XL   | Yes          | JS backend | Uses the JS backend for real; page code calls Cheby only through `run` and callbacks (D-2253), and std has no DOM bindings                                   |

D-057 rules out macros and derive in v1, so neither is listed.

## Not features, but open

- No release is tagged. The only tag is `nightly`. Cutting v0.1.0 waits for its own decision (D-2114).
- No branch but the bench branches below has work that `main` lacks, apart from those still in review.
- Leftovers: three `w*-bench` branches on origin.
