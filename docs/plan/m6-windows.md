# M6 on Windows: where to start

This page is for whoever works on M6's Windows packages on the Windows host itself (D-3141). The packages, their
dependencies and what "done" means are in [`m6-v1.md`](m6-v1.md). The rules for all work are in
[`AGENTS.md`](../../AGENTS.md). This page adds what neither says.

## Where M6 stands

Everything that can be finished without Windows is merged into `m6`. 32 of the 88 steps are left:

- 15 need the host: A1, W1 to W8, W11 to W15 and H3.3.
- 14 come after those: W9, L4 to L7, A2, D4 to D7, R4, H3.4, H7 and X1. W9's COFF writer can be written on Linux.
- W10 is built. Its last check is the same link on Windows, with the same bytes as on Linux (D-3136).
- L2 and L3 wait for the release workflow, which runs from `main` only.

**No code that Cheby generates has ever run on Windows.** CI builds the workspace there and runs only the tests that
execute no generated code. The header of `.github/workflows/ci.yml` lists what is left out and why (D-545, D-641,
D-714). A green Windows job says nothing yet about the JIT or fibers.

## Setting up the host (A1)

| Tool                                                                  | Why                                                     |
| --------------------------------------------------------------------- | ------------------------------------------------------- |
| Git, with `git config --global core.longpaths true`                   | paths below `target\` get long                          |
| rustup                                                                | installs the version of `rust-toolchain.toml` by itself |
| Visual Studio Build Tools with the C++ workload and a Windows SDK     | `link.exe` for Rust, and `cl.exe` for mimalloc (D-890)  |
| `cargo install cargo-nextest --locked`                                | tests run under nextest only (D-1553)                   |
| Node 24                                                               | the `@js` trials (W8)                                   |
| Debugging Tools for Windows, an option of the Windows SDK's installer | `cdb`, for W2, W3 and D4 to D7                          |
| tree-sitter CLI, typos, taplo                                         | `cargo xtask cross-check` and the lints                 |

The licences of Microsoft's tools and libraries are accepted by the user, never by an agent. That includes the prompt of
`cargo xtask windows-libs` and `CHEBY_MICROSOFT_LICENSE` (D-3133). An acceptance on another machine does not carry over.

`cargo xtask doctor` lists the tools that are missing. A full build and its tests take 30 to 50 GB. The baseline to
reach first is what CI runs:

```sh
cargo build --workspace --all-targets --locked
cargo build -p cheby_rt_exe --locked
cargo xtask test
```

A1 is done when this is green on the host.

## Order

1. **W1, the JIT.** `cheby run` prints from example 001. Start with the reservation tests in `crates/cheby_jit/src/memory.rs`:
   they run no generated code, and the Windows path of the reservation has never run. `TODO(M6)` notes mark test code
   that is not built on Windows.
2. **W2, fibers**, then **W3**, the backtrace's walk. `Runtime::new` returns `Unsupported` until W2.
3. **W4, W5 and W6**: sockets and timers, files and processes, TLS.
4. **W7, the tests come back.** 714 tests carry `#[cfg_attr(windows, ignore = …)]`, 523 of them for fibers. Take an
   attribute off in the package that makes its test pass, and leave W7 the rest.
5. **W9 and W11**, executables. The entry for W11 is `cheby_driver::windows_libs::windows_libs`. A link names each library
   in full and passes `/nodefaultlib` (D-3134). `cargo xtask windows-link` links the runtime archive as W11 will, and on
   Windows it also runs the program (D-3136). It needs `cargo xtask windows-libs` first.
6. The rest follows the tables of `m6-v1.md`. Checkpoint CP1 is reached with W7, and it is a stop for the user's review.

W1 to W7 depend on each other, so they are one after another.

## Working beside other clones

- Give each package a branch from `m6`, and merge it into `m6` when its tests pass. Fetch first: a session on another
  machine may have pushed to `m6`.
- `cargo xtask decisions next-id` sees the branches of its own clone only. Run `git fetch` before it, and push a branch
  with new decisions soon. The last used ID is D-3141.
- A push to `m6` starts no CI. `gh workflow run ci.yml --ref m6` does, and it cancels a run in progress. GitHub often
  cancels the macOS jobs for lack of a machine: `gh run rerun <id> --failed` starts them again.
- Failures of M6's own tests do not turn CI red (D-288). Read the counts at the end of each test job's log, such as
  `pending UI tests: 406 of 406 pass`, or run with `CHEBY_PENDING=require`.
- The scheduler's TLA+ model names Rust functions of the workers, parking, timers, cancellation and the blocking pool.
  `cargo xtask model-guard --base main` says when a change to one needs the model to follow (D-2668).
- Windows on aarch64 has no host. Write its context switch beside the x86-64 one, and read it from CI's
  `windows-11-arm` (D-2470, W13).
- A sentence of `m6-v1.md`'s `Status` that starts with a package's name and "is done:" makes `cargo xtask coverage` ask
  for the tests of its decisions (D-2981).
