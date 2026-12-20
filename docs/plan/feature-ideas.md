# Feature ideas, ranked

Status: **ideas, not decisions**. Written on 2026-12-12 from the plan files, the open items of the decision log and a review of what the language and std lack, and brought up to date on 2026-12-18, after M5 ended, and on 2026-12-19, after M6's design. A feature here changes nothing until its decision-log entry exists, and a language change needs one before the spec, the examples or the compiler move (AGENTS.md, "Source of truth").

## How the list is ranked

Each feature is weighed by four things, in this order:

1. Whether it is on the path to v1, or work in flight that decays while it waits.
2. How many programs or users it helps, and how often.
3. Its size, from S (days) to XL (a milestone).
4. Whether it waits on another feature.

Rank 1 is the next thing to start. Within a group, a lower rank goes first. Sizes are rough. "Design first" says whether a design session with log entries comes before code; "planned" means the plan files already hold that design, and "Done" that the design is logged, with the decision to start reading from. Features that are built move to the last section, with the decisions to read.

## Now

| Rank | Feature                                                                                | Area         | Size | Design first | Depends on           | Why this rank                                                                                                                                                            |
| ---- | -------------------------------------------------------------------------------------- | ------------ | ---- | ------------ | -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1    | M6: the lanes of `m6-v1.md`, from the linker and Windows to the features and hardening | Milestone    | XL   | Done, D-2467 | Nothing              | The critical path to the candidate `v1.0.0-rc.1`: about 80 packages in six lanes, with three checkpoints (D-2492, D-2494)                                                |
| 2    | A Lean 4 model of the language, the sequential core first                              | Verification | XL   | Done, D-2360 | M6's features logged | 1.0 waits for its proofs (D-2362), which are M7's exit; it starts when the sessions on capabilities and `std::json` are logged (D-2489); `formal/` does not exist yet    |
| 3    | Contracts: `requires`, `ensures` and `invariant`, checked in every build               | Language     | M    | Done, D-2328 | Nothing              | Gates 1.0 and is built in M6 (D-2468, D-2535); checked in every build, with proved checks left out (D-2531, D-2536); std's argument conditions become contracts (D-2341) |
| 4    | Decide `memo::fix` with this year's Advent of Code cases                               | Std          | S    | Yes          | Nothing              | The note said "reconsider after AoC 2026"; the evidence is fresh now                                                                                                     |
| 5    | Playground and learning track: their open items and a test in CI                       | Ecosystem    | L    | Done, D-2447 | Nothing              | Built in `cheby-lang/playground` (D-2460), with a track of 61 exercises (D-2461); the cheapest way to try Cheby                                                          |

## Next

| Rank | Feature                                                         | Area         | Size | Design first | Depends on | Why this rank                                                                                                                                                          |
| ---- | --------------------------------------------------------------- | ------------ | ---- | ------------ | ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 6    | Every schedule of a property up to a bound on switches          | Testing      | M    | Done, D-2356 | Nothing    | A passing property then covers every interleaving up to the bound; designed on top of controlled cases (D-1832)                                                        |
| 7    | `std::regex`, one engine with the same results on both targets  | Std          | L    | Yes          | Nothing    | No regex in std; scripts and text parsing need it                                                                                                                      |
| 8    | Command-line flag parsing                                       | Std          | M    | Yes          | Nothing    | `std::env` has only `args`; every CLI tool parses flags by hand                                                                                                        |
| 9    | `cheby build` with nothing installed, and for other platforms   | Distribution | L    | Done, D-2471 | Nothing    | An embedded `lld`, stub libraries and `--platform` (D-2472 to D-2476); the pre-filled std cache is dropped, since a first use costs under a second (D-2478); M6 lane L |
| 10   | `std::json` redesign: decoders in one pass, encoders that write | Std          | M    | Yes          | Nothing    | Gates 1.0 and is built in M6 after its session (D-2468); the largest speed gain left in the comparison (`json_roundtrip`)                                              |
| 11   | Detect partial deadlocks and leaked fibers                      | Runtime      | M    | Yes          | Nothing    | Only a global deadlock is caught today (D-724, D-857)                                                                                                                  |
| 12   | `cheby run --watch` and `cheby test --watch`                    | Tooling      | S    | Partly       | Nothing    | The cache already makes reruns cheap                                                                                                                                   |
| 13   | `cheby test --coverage`                                         | Tooling      | M    | Yes          | Nothing    | Line coverage from the line tables the compiler already writes                                                                                                         |
| 14   | Profiler: `cheby run --profile` and flame graphs                | Tooling      | M    | Yes          | Nothing    | Users cannot find their own hot spots; `CHEBY_RT_STATS` has counters only                                                                                              |
| 15   | Format specs in interpolation, such as width and precision      | Language     | S    | Yes          | Nothing    | Tables and fixed-point output without helper calls; touches grammar and tree-sitter                                                                                    |
| 16   | A benchmark of LLMs writing Cheby                               | Agents       | M    | Partly       | Nothing    | Measures whether the guide and helps cut agents' mistakes                                                                                                              |
| 17   | Time zones and local time                                       | Std          | L    | Yes          | Nothing    | `time.md` leaves them out; calendars and local logs need them                                                                                                          |
| 18   | `std::seq`, lazy sequences                                      | Std          | M    | Yes, paused  | Nothing    | Pipelines that build no list per stage; two answers already given                                                                                                      |

## Later, before v1

| Rank | Feature                                                                                                                                                | Area         | Size | Design first | Depends on | Why this rank                                                                                                                                                |
| ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------ | ---- | ------------ | ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 19   | `cheby verify`: proofs of a package's contracts with a pinned SMT solver                                                                               | Verification | XL   | Done, D-2344 | Contracts  | Gates 1.0 and is built in M6 (D-2468, D-2535); Z3 from a mirror, `[verify]`, `cheby.proofs` and models of std (D-2539 to D-2545); options and codes are open |
| 20   | Rust foreign code in packages: a package calls Rust crates through `@external`, built by cargo and linked in                                           | Interop      | L    | Yes          | Nothing    | Opens the crates ecosystem to packages; today a package carries only C code (D-1306); native only, as a package may declare (D-190)                          |
| 21   | npm packages on JS: npm dependencies in `cheby.toml`, written to `package.json` and installed by `cheby fetch`; later, bindings generated from `.d.ts` | Interop      | M    | Yes          | Nothing    | npm is the JS ecosystem; `@async` and generic externals already fit (D-186); a package with npm dependencies is JS-only (D-190)                              |
| 22   | One command or MCP server for agents: check, test and doc lookup as JSON                                                                               | Agents       | S    | Partly       | Nothing    | Builds on `--format json` and the `claude-cheby` plugin                                                                                                      |
| 23   | Snapshot tests with `--bless` for users                                                                                                                | Testing      | S    | Yes          | Nothing    | The repository's harnesses work this way; users cannot                                                                                                       |
| 24   | Benchmark blocks beside `test` blocks                                                                                                                  | Tooling      | M    | Yes          | Nothing    | Users can measure their own code                                                                                                                             |
| 25   | TOML and CSV                                                                                                                                           | Std          | M    | Yes          | Nothing    | Config and data files; JSON is the only format                                                                                                               |
| 26   | Structured failures in `cheby test --format json`                                                                                                      | Tooling      | S    | Partly       | Nothing    | Kind, location and backtrace as keys (D-1946)                                                                                                                |
| 27   | `cheby check --fix --dry-run`                                                                                                                          | Tooling      | S    | No           | Nothing    | Lists what `--fix` would change (D-1945)                                                                                                                     |
| 28   | `cheby build FILE`, and single files that import neighbours or dependencies                                                                            | Tooling      | S    | Yes          | Nothing    | Open since D-1949                                                                                                                                            |
| 29   | BigInt: text conversion below quadratic, division by zero at the caller                                                                                | Std          | S    | No           | Nothing    | Known gaps of D-2111                                                                                                                                         |
| 30   | `cheby doc <path>` lists satisfied interfaces; search by type                                                                                          | Tooling      | S    | Partly       | Nothing    | Open since D-1947                                                                                                                                            |
| 31   | REPL: completion, history search, `:type`, `:doc`                                                                                                      | Tooling      | M    | Partly       | Nothing    | Faster exploration through the LSP machinery                                                                                                                 |
| 32   | Actors and supervision as a library                                                                                                                    | Std          | M    | Yes          | Nothing    | D-013 promises it on top of channels                                                                                                                         |
| 33   | Package index with `cheby doc` pages                                                                                                                   | Ecosystem    | M    | Yes          | Nothing    | Lets people find packages                                                                                                                                    |
| 34   | Public benchmark pages from `../cheby-compare`                                                                                                         | Ecosystem    | S    | No           | Nothing    | Shows the numbers already measured                                                                                                                           |

## M6 and v1 polish

| Rank | Feature                                                                    | Area         | Size | Design first | Depends on | Why this rank                                                                                                      |
| ---- | -------------------------------------------------------------------------- | ------------ | ---- | ------------ | ---------- | ------------------------------------------------------------------------------------------------------------------ |
| 35   | Windows: executables, fibers, `install.ps1`                                | Platforms    | XL   | Done, D-2479 | M4         | A whole platform; M6 lane W, on the MSVC ABI with Microsoft's libraries fetched                                    |
| 36   | Full debug info: variables, and formatters for lldb, gdb and Visual Studio | Tooling      | L    | Done, D-2481 | Nothing    | Only line tables today; DWARF, a `.dSYM` of our own and CodeView in a PDB (D-2480 to D-2482); M6 lane D            |
| 37   | Equality, hashing and printing generated per type                          | Compiler     | M    | Planned      | Nothing    | Speed in map- and set-heavy code (D-252); built only if a profile shows 5% or more (D-2484)                        |
| 38   | Release records for a package's own modules                                | Compiler     | M    | Planned      | Nothing    | Incremental release builds; M6 package R1 (D-2484)                                                                 |
| 39   | Checked in-place annotation, as Koka's `fip`                               | Language     | M    | Yes          | Nothing    | Guarantees reuse that the marks only show                                                                          |
| 40   | Capabilities: a package declares network, file or process use              | Packages     | L    | Done, D-2496 | Nothing    | Gates 1.0 (D-2468); declared by package in seven names and granted by the root; M6 packages F2.1 to F2.7 (D-2516)  |
| 41   | Rewrites for breaking changes, as `go fix`                                 | Tooling      | M    | Yes          | Nothing    | Each change before 1.0 ships with a `--fix` rewrite                                                                |
| 42   | Unicode normalization of strings                                           | Std          | S    | Yes          | Nothing    | Only path normalization exists                                                                                     |
| 43   | Compression: gzip and deflate                                              | Std          | M    | Yes          | Nothing    | Fits beside `std::digest` and `std::base64`                                                                        |
| 44   | Metrics and tracing beside `std::log`                                      | Std          | M    | Yes          | Nothing    | Services need them                                                                                                 |
| 45   | WebSocket, HTTP/2 and a TLS server                                         | Std          | L    | Yes          | Nothing    | The server speaks HTTP/1.1 only                                                                                    |
| 46   | Bindings generated from a C header                                         | Interop      | M    | Yes          | Nothing    | Each `@external` is written by hand                                                                                |
| 47   | SQLite package outside std                                                 | Ecosystem    | M    | No           | Bindings   | Tests foreign code from packages                                                                                   |
| 48   | Embedding Cheby in a Rust or C host                                        | Interop      | L    | Yes          | Nothing    | `cheby.h` is a stub (D-1196)                                                                                       |
| 49   | Mutation testing                                                           | Testing      | M    | Yes          | Nothing    | Grades a test suite                                                                                                |
| 50   | Kani on the kernels and a TLA+ model of the scheduler                      | Verification | L    | Done, D-2366 | Nothing    | Proofs beside Miri and loom (D-2367); the TLA+ model is M6's, before the pool's session, and Kani is M7's (D-2485) |

## After 1.0

| Rank | Feature                        | Area     | Size | Design first | Depends on | Why this rank                                                                                                                                                |
| ---- | ------------------------------ | -------- | ---- | ------------ | ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 51   | Named or default arguments     | Language | L    | Yes          | Nothing    | Record updates cover most uses; worth an explicit yes or no                                                                                                  |
| 52   | WebAssembly backend            | Targets  | XL   | Yes          | Nothing    | A third backend; Cranelift cannot emit wasm                                                                                                                  |
| 53   | Units of measure               | Language | XL   | Yes          | Nothing    | Research-sized. Refinement types left this row: refined aliases are built in M6 (D-2521, D-2535)                                                             |
| 54   | Exported functions for JS code | Interop  | L    | Yes          | Nothing    | A JS build is a program in v1 (D-2253, ADR-0091). It has TypeScript declarations of `run` and `cheby:ffi` only (D-2297); exported functions would add theirs |
| 55   | The playground site in Cheby   | Interop  | XL   | Yes          | Nothing    | Uses the JS backend for real; page code calls Cheby only through `run` and callbacks (D-2253), and std has no DOM bindings                                   |

D-057 rules out macros and derive in v1, so neither is listed.

## Not features, but open

- No release is tagged. The only tag is `nightly`. `v0.1.0` is cut when the archives of all five platforms install, at M6's second checkpoint (D-2490).
- No branch but the bench branches below has work that `main` lacks, apart from those still in review.
- Leftovers: three `w*-bench` branches on origin.

## Done since 2026-12-12

| Feature                                                                       | Area      | Where to start reading |
| ----------------------------------------------------------------------------- | --------- | ---------------------- |
| Property testing, waves 1 to 4                                                | Testing   | D-1832                 |
| Deterministic simulation testing, as controlled cases with a seeded scheduler | Testing   | D-1832, D-2035         |
| JS backend, M4                                                                | Milestone | D-2252, D-2374         |
| Tail calls modulo cons                                                        | Compiler  | D-2244                 |
| LSP memory marks and checkpoint 3                                             | Tooling   | D-2375, D-2464         |
| Rest of the LSP: JSON code action, further features and Zed                   | Tooling   | D-2436                 |
| `cheby doc` HTML and doc examples run as tests                                | Tooling   | D-2437, D-2440         |
| M5, the tooling                                                               | Milestone | D-2466                 |
| M6's design, with M7 split off for 1.0                                        | Milestone | D-2467                 |
