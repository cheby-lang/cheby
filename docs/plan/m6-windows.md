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

Before W1 no code that Cheby generates had ever run on Windows. The header of `.github/workflows/ci.yml` lists what CI
leaves out there and why (D-3144, D-3148).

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

1. **W1, the JIT.** Done: `cheby run` prints from example 001 (D-3142 to D-3145).
2. **W2, fibers.** Done: every program runs on them (D-3146 to D-3148).
   **W3**, the backtrace's walk. Done: the slow-path stubs are System V's (D-3149).
3. **W4**, sockets and timers. Done, with `mio`'s poller (D-3150, D-3151). **W5**, files, processes and console events. Done (D-3152 to D-3154). **W6**, TLS, hashes and git dependencies. Done (D-3155, D-3156).
4. **W7, the tests come back.** Done: what is still ignored builds an executable or C code (D-3158).
5. **W8**, JS. Done (D-3159). **W9**, COFF. Done (D-3160). **W11**, executables. Done, with W10's last check (D-3161 to D-3165).
   **W12**, C code. Done: `cargo xtask test` finds Visual Studio's compiler by itself (D-3166 to D-3169).
   **W13**, aarch64. Done, read from CI (D-3170). **W14**, the cache. Done (D-3171, D-3172).
   The tests that build executables need Microsoft's libraries: `cargo xtask windows-libs --pinned` fetches them once you
   have accepted the terms, and `cargo xtask test` finds them.
6. The rest follows the tables of `m6-v1.md`. Checkpoint CP1 is reached with W7. The user waived its stop (D-3157).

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
