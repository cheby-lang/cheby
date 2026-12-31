# AGENTS.md

Guidance for coding agents working in this repository.

## What this repository is

The home of the Cheby programming language and its reference implementation, in the phase before 1.0. Milestones M1, the single-fiber core, M2, the runtime, M3, AOT output and the build cache, M4, the JavaScript backend, and M5, the tooling, are done (see the `Status` sections of `docs/plan/m1-core.md`, `docs/plan/m2-runtime.md`, `docs/plan/m3-aot-and-cache.md`, `docs/plan/m4-js.md` and `docs/plan/m5-tooling.md`). M6, the 1.0 candidate, is in progress, and `tests/milestone` names it: `docs/plan/m6-v1.md` lists its lanes and packages. M7, the 1.0 release, follows it: `docs/plan/m7-release.md`.

Design documents:

- `docs/decisions/LOG.md`: the decision log, `D-001` onward. This is the source of truth.
- `docs/adr/`: ADRs for the significant decisions, `NNNN-kebab-slug.md`.
- `docs/spec/`: the language specification, one chapter per file, with the grammar in Appendix A.
- `docs/stdlib/`: the standard-library specification, one file per module (D-220).
- `docs/plan/`: the implementation plan, milestones M0-M7. Each milestone file has a `Status` section.
- `docs/examples/`: 37 example programs with their goldens, the conformance suite (D-275).
- `docs/diagnostics/`: one explanation per diagnostic code, `E0001.md` and `W0001.md` onward (D-420).
- `docs/models/`: TLA+ models of the runtime's protocols, which `cargo xtask tla` checks in the nightly workflow (D-2614, D-2616). Each model's `code.toml` lists the Rust functions its actions model, and `cargo xtask model-guard` fails CI when one changes and the model does not, unless `reviewed.toml` records a review (D-2668, D-2712 to D-2715).
- `docs/guide/agents.md`: the guide for coding agents that `cheby guide` prints and `cheby new` writes as `AGENTS.md` (D-1952).
- `docs/guide/trust.md`: what a verified build guarantees and what a proof of `cheby verify` rests on (D-2673, D-2968). A change to what the prover trusts changes this page.
- `docs/guide/installing.md`, `docs/guide/editors.md` and `docs/guide/debugging.md`: the guides for users that the README links. A new setting of the language server or option of the installers goes there, not into the README.

Implementation:

- `crates/`: the Cargo workspace, 21 `cheby_*` crates (D-270, D-284). [`docs/plan/architecture.md`](docs/plan/architecture.md) describes each crate and the compiler pipeline.
- `std/`: the standard library's Cheby sources, with their `test` blocks next to the code (D-479), and its JavaScript kernels, the `.mjs` files.
- `runtime-js/`: the JavaScript runtime, with its tests in `runtime-js/tests/`. [`docs/plan/js-backend.md`](docs/plan/js-backend.md) is the contract between it, the compiler and std's kernels.
- `tests/`: the conformance, UI, REPL and language server harnesses and their inputs, `tests/support` (shared harness code), `tests/browser` (the browser smoke test), `tests/milestone` and `tests/tree-sitter-cheby.rev`.
- `xtask/`: developer commands, run as `cargo xtask <command>`.
- `dist/`: the installers `install.sh` and `install.ps1`, `publish-nightly.sh`, which publishes a nightly (D-3252), and `cargo-about`'s configuration for the release archives that `cargo xtask dist` builds and `.github/workflows/release.yml` publishes (D-2114, D-2118, D-2120).
- `bench/gen`: the synthetic project generator for compile-speed budgets (D-291).
- `fuzz/`: `cargo fuzz` targets. They need a nightly toolchain and are outside the workspace.

Sibling repositories, usually checked out next to this one:

- `../tree-sitter-cheby`: the editor grammar and highlight queries.
- `../zed-cheby`: the Zed extension, which copies the highlight queries and pins a grammar commit.
- `../playground`: the playground and its learning track, which pin a commit of this repository and the grammar's (D-2460). `cargo xtask check-playground` type-checks its compiler against this checkout, as `nightly.yml` does (D-3013).

## Source of truth

1. **Decision log** wins. The spec is derived from it and cites decisions as `(D-NNN)`.
2. **Spec** next. Appendix A wins over grammar snippets in the chapters, and a disagreement between them is a spec bug.
3. **Examples** must follow the spec. If an example needs something the spec does not allow, that is a gap: settle it in the log first, then update the spec, then the example.
4. **Implementation** follows all three. Where the compiler disagrees with the spec, the compiler is wrong, unless the log settles it the other way.

Never change language behavior in the spec, the examples or the compiler without a decision-log entry behind it. If a request implies a new or changed decision, ask the user before writing it down.

## Decision log and ADRs

- The log is append-only. New decisions go under a new `## YYYY-MM-DD: <topic>` session heading at the end, with a one-line `Goal:`.
- Entry format: `- **D-NNN Title**: decision. Why: reason.` IDs come from one sequence and are never reused. Take the next one from `cargo xtask decisions next-id`, which reads the log of every branch and worktree (D-1941). Mention rejected alternatives in the "Why" when they matter.
- Superseding: strike the old entry through (`~~…~~`) and append `Superseded by D-NNN.`, and end the new entry with `Supersedes D-NNN.` Use `Refines D-NNN.` or `Extends D-NNN.` for narrower changes. Update the old ADR's `status` line only, never its body.
- Each session has an `Open:` list. Settled items are struck through with `→ D-NNN` or `Done: …`, not deleted.
- An ADR is written only for decisions that are hard to reverse, surprising without context, and a real trade-off. Use frontmatter `status`, `date` and `log`, then a short body, optionally followed by `## Considered options` and `## Consequences`. Link it from the log entry with `→ [ADR-NNNN](../adr/…)`. Take its number from `cargo xtask decisions next-adr` (D-1943).
- Plan-level decisions also go in the decision table of `docs/plan/README.md`.
- The log is too long to read whole. `cargo xtask decisions show D-244` prints an entry with the decisions it names, the entries that name it, and where the spec, the tests and the code cite it. `cargo xtask decisions search WORD…` lists the entries that have every word. `cargo xtask decisions lint` checks the log's form, that every `D-NNN` in the repository is an entry, and that an ADR number has one file (D-1940, D-1942, D-1943).
- Design sessions follow the `grilling` skill if it is available.

## Spec conventions

- Normative words: **must**, **must not**, **may**, **should**. Text marked _Note_ or _Example_ is informative.
- Grammar uses the EBNF notation described in `docs/spec/README.md`.
- An unsettled gap is marked `> **Open (OQ-<chapter>-<n>):** … _Proposed:_ …` and is replaced by normative text that cites the settling decision.
- When a decision lands, update every chapter it affects, the overview tables in `01-overview.md` and Appendix A in the same change.
- Standard-library names are specified in `docs/stdlib/`, one file per module (D-220). Tier 1 is drafted, with open gaps marked `OQ-<module>-<n>` (D-352). Names of later tiers, such as `fiber::spawn`, stay provisional until their tier is written (D-174, D-199).
- Diagnostic codes stay out of the spec. A new code gets an explanation in `docs/diagnostics/` that cites its spec sections, and a UI test whose golden pins it (D-420, D-476).

## Writing style

- Plain, short sentences. State the rule first, then the reason.
- Markdown tables are aligned the way Prettier formats them.

## Writing Cheby code

Code in the spec, the ADRs, the examples, `std/` and the tests must be valid Cheby in the form `cheby fmt` will produce: two-space indentation, no semicolons, trailing commas in multi-line lists, a width of 100 columns, type bodies and pipelines always broken with one variant, field or stage per line, an arm's body on the arm's line with one space before `=>`, `_` between groups of three digits in a decimal number of five or more digits, and the imports in up to three blocks, the standard library's, other packages' and the package's own, each sorted by path (D-1953).

The rules that differ from the languages a model knows are in [`docs/guide/agents.md`](docs/guide/agents.md), the guide the toolchain ships: `cheby guide` prints it, and `cheby new` writes it as a package's `AGENTS.md` (D-1952). Read it before writing Cheby. A test checks, formats and runs every code block of it, and parses every command it shows, so it does not go stale. Here its commands are run as `cargo run -p cheby_cli -- <command>`, such as `cargo run -p cheby_cli -- doc list::map` or `cargo run -p cheby_cli -- check probe.cheby`.

When unsure, find a similar construct in `docs/examples/` or `std/` and check the relevant spec chapter.

## Examples

- Each example lives in `docs/examples/NNN_snake_name/` with `cheby.toml` (`name`, `version`) and `src/main.cheby`, plus any other modules. Use the next free number.
- Start every module with a `//!` comment that says what it does.
- Goldens sit next to the sources: `expected.stdout`, and optionally `expected.stderr`, `expected.exit`, `stdin`, `args` and `env`. `test.toml` names the milestone in which the example must pass. The layout is in [`docs/plan/testing.md`](docs/plan/testing.md) §1.
- Output must be deterministic. Sort before printing `Map` contents, and pass seeds in explicitly. If an example cannot be made deterministic, change the example, never the harness.

## Syntax changes and tree-sitter

The tree-sitter grammar must accept every example, UI test, REPL input and std source that the compiler parser accepts, and reject the rest (D-272). After changing syntax, run this here:

```sh
cargo xtask cross-check   # needs tree-sitter-cli
```

It uses the grammar at the commit pinned in `tests/tree-sitter-cheby.rev` (D-290). After changing the grammar, also run this from `../tree-sitter-cheby`:

```sh
npm run parse-examples   # must report 0 failed parses
npm run parse-wasm       # the Wasm build that Zed loads; fails on a C function it lacks
npm test
```

If the grammar or the queries need updating, do that in the sibling repositories and bump `tests/tree-sitter-cheby.rev`. Tell the user that `../zed-cheby/languages/cheby/highlights.scm` and the `rev` in `extension.toml` need to follow.

## Implementation

Follow `docs/plan/`, especially `architecture.md`, `testing.md` and the file of the milestone in progress.

- Rust is pinned on edition 2024 in `rust-toolchain.toml` (D-277), the only place the stable version is written. CI reads it through `.github/actions/rust-toolchain`. A bump also updates `rust-version` in `Cargo.toml`. Bump it only in its own change.
- The locality rule (D-246): type-checking a module may use only the interfaces of its dependencies, never their bodies.
- The parser is hand-written over a lossless CST (D-272, D-280).
- Gaps found while implementing go into the decision log and the spec before the code relies on an answer. Never resolve them with ad-hoc compiler behavior.
- Plan-level open questions in `docs/plan/README.md` need a decision before the tasks that depend on them start. OQ-P12, the last, is settled provisionally by D-2665, and the first nightly reading of D-2483 confirms it.

### Building and testing

CI (`.github/workflows/ci.yml`) runs these commands on every push to `main`, and on another branch only when started by hand, with `gh workflow run ci.yml --ref <branch>` (D-1956). A change must pass them:

```sh
cargo build --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked
cargo fmt --all --check
cargo xtask test                  # every test under cargo-nextest, the harnesses included
cargo xtask coverage              # a decision cited in the spec has a test, a reason or a package to come
cargo xtask decisions lint        # the decision log's form, every D-NNN names an entry, ADR numbers
cargo xtask model-guard --base main   # a function the scheduler's TLA+ model names changed alone
cargo xtask cross-check           # compiler parser against tree-sitter
cargo xtask test-std              # std's own test blocks, one module at a time; std's warnings fail it
cargo xtask test-std --target js  # the same tests on Node; `--host bun` on Bun
cargo xtask verify-std --check    # std/cheby.proofs is what the prover proves; without the flag it is renewed
cargo xtask test-browsers         # some examples in Chromium, Firefox and WebKit; needs Playwright
node --test runtime-js/tests/*.test.mjs   # the JavaScript runtime's own tests; also `bun test`
cargo xtask check-examples        # cheby check in every example
# cheby fmt's form in std and the examples
cargo run --locked -q -p cheby_cli -- fmt --check $(git ls-files 'std/*.cheby' 'docs/examples/*/src/*.cheby')
cargo xtask check-determinism     # same outputs, JavaScript too, across thread counts and paths
cargo xtask same-bytes DIR        # the executables of the @cross trials, the same from every host
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --document-private-items --locked
typos                             # spelling (_typos.toml)
taplo fmt --check                 # TOML formatting (.taplo.toml)
actionlint                        # the workflows, and their scripts through shellcheck
shellcheck --shell=sh dist/install.sh dist/publish-nightly.sh   # the installer (D-2121), the nightly's release
cargo deny --locked check         # advisories, licences and sources (deny.toml)
cargo check --manifest-path fuzz/Cargo.toml --bins --locked   # fuzz/Cargo.lock is current
```

- `fuzz/` is outside the workspace and has its own `Cargo.lock`, which also locks the dependencies of the workspace crates it builds. A change to `Cargo.lock` or to a dependency in any `Cargo.toml` updates it in the same change: run `cargo update --manifest-path fuzz/Cargo.toml`, then the check above. CI's `sanitize-cfg` job fails on a stale `fuzz/Cargo.lock`, and `cargo xtask affected` does not list that check.

- The workspace lints are in `Cargo.toml` (D-423, D-1560). Exempt code with `#[expect(lint, reason = "…")]` on the smallest item, never `#[allow]` (D-422). Every `unsafe` block has a `// SAFETY:` comment directly above it, a loop over a hash map or set says why its order cannot reach the output, and a `match` lists its enum's variants instead of `_`, except on `SyntaxKind` and in tests.

- Tests run under [cargo-nextest](https://nexte.st), never `cargo test`, which is not supported (D-1553). Install it with `cargo install cargo-nextest --locked`. `cargo xtask test [ARGS]` builds the runtime archive, which `cheby build` links, then runs `cargo nextest run --workspace --locked ARGS` with one build cache shared by the whole run, and prints the harnesses' pending summary at the end (D-1554, D-1556, D-1950). A plain `cargo nextest run` works too, but every harness trial then compiles `std` from scratch, and the archive is as stale as the last `cargo build -p cheby_rt_exe` left it. Select tests with nextest's filters: `cargo xtask test -E 'binary_id(cheby_cli::ui)' deadlock`. `.config/nextest.toml` holds the configuration, and CI uses its `ci` profile (D-1558). `cargo xtask junit-report --html FILE` renders that profile's JUnit report as an HTML page, which CI shows in each job's summary and uploads (D-1559). Doctests do not run.
- Locally, run only the tests a change can affect, and leave the whole suite to CI, which takes about 16 minutes. `cargo xtask affected` prints the commands of the list above that the uncommitted changes can fail, and `cargo xtask affected --run` runs them, each with its output in a file under `target/affected/`; `--base main` takes every change of the branch (D-1948). What it does by rule is this: A change to one std module, for example, needs its test blocks (`cargo xtask test-std io`), the UI tests and LSP goldens that name it (`cargo xtask test -E 'binary_id(cheby_cli::lsp)' completion`), the MIR and CLIF goldens that pin its code (`cargo xtask test -E 'package(cheby_driver) & test(/mir_of|clif_of|aot_001/)'`), and, when it adds or changes an `@external`, the checks of kernels against their declarations (`cargo xtask test -E 'package(cheby_runtime) & test(/kernels_match/)'`). Run the whole suite only for a broad change, such as one to the compiler or the runtime, or when asked.
- The harnesses are test targets of `cheby_cli`: `conformance` (the examples), `ui` (`tests/ui/`), `repl` (`tests/repl/`) and `lsp` (`cheby lsp` over stdio, with its tests in `tests/lsp/`). Run one with `cargo xtask test -E 'binary_id(cheby_cli::<name>)'`. Their trial names start with the expectation, such as `[pass]` or `[pending]`, which changes with `tests/milestone`. From M4 every example and UI run test also has an `@js` trial, on `node` or the host that `CHEBY_JS_HOST` names, against the same goldens (D-2286). A UI check test's `.stderr` golden is also the expected output of an `lsp` parity trial, so a changed golden can fail both harnesses.
- `tests/ui/` holds one rule per test, grouped by spec chapter. The header comment says whether the test must compile, fail or run. [`tests/ui/README.md`](tests/ui/README.md) documents every directive, and `// @decisions:` names the decisions a test pins, which `cargo xtask coverage` reads.
- Send the output of a build, lint or test run to a file, then search the file: `cargo xtask test > "$LOG" 2>&1; grep -E 'FAIL|Summary' "$LOG"`. Never pipe cargo straight into `tail`, `head` or `grep`, because a filter that hides the line you need costs a second run. Run a command that may take more than a few minutes in the background, and never the same command twice without a change between the runs.
- If a small rebuild takes minutes, count the entries of `target/debug/deps` before looking elsewhere. On macOS, rustc used to leave millions of stale `*.rcgu.o` files there, and every rustc lists the directory first. `.cargo/config.toml` now stops that, but a `RUSTFLAGS` variable turns its flag off. `cargo xtask doctor` counts them, and reports the tools of the list above that are missing or not at CI's version, a tree-sitter pin that the sibling checkouts do not share, worktrees whose directory is gone, and a stale runtime archive (D-1950). It changes nothing.
- `cargo xtask bless [FILTER]` rewrites goldens from the current `cheby` (D-292). Review blessed changes like code.
- The harnesses follow `tests/milestone` (D-288). Tests of earlier milestones must pass, those of the milestone in progress are pending, and those of later milestones must fail. `CHEBY_MILESTONE`, `CHEBY_PENDING=require` and `CHEBY_PENDING_ALLOW` make a stricter run, for example to check a milestone's exit (D-544, D-567).
- On Windows, the tests that build executables need Microsoft's libraries. `cargo xtask windows-libs --pinned` fetches them into `target/windows-libs/` once the user has accepted Microsoft's terms, which an agent never does for them, and `cargo xtask test` finds them there (D-3165). The tests of C code use Visual Studio's compiler, which it finds too (D-3169). Every test runs there, but for a few that pin what Windows does not have, such as FIFOs, whose attribute says so (D-3144).
- Compile speed is reported with `cargo xtask bench-compile [--quick]` (D-247), and `cargo xtask bench-budgets` reads the budgets and fails on a miss, nightly (D-2483, D-2662).
