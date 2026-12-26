# Cheby

[![CI](https://github.com/cheby-lang/cheby/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/cheby-lang/cheby/actions/workflows/ci.yml?query=branch%3Amain+event%3Apush)
[![Nightly](https://github.com/cheby-lang/cheby/actions/workflows/nightly.yml/badge.svg?branch=main&event=schedule)](https://github.com/cheby-lang/cheby/actions/workflows/nightly.yml?query=branch%3Amain+event%3Aschedule)
[![Miri](https://github.com/cheby-lang/cheby/actions/workflows/miri.yml/badge.svg?branch=main&event=schedule)](https://github.com/cheby-lang/cheby/actions/workflows/miri.yml?query=branch%3Amain+event%3Aschedule)

Cheby is a statically typed, expression-oriented programming language with immutable data, lightweight fibers and deterministic memory management. Its syntax is inspired by Rust, its semantics by Gleam and Erlang, and its concurrency by Go. Programs compile to native code through Cranelift and to JavaScript.

> **Status:** pre-1.0. The language specification is a draft. The reference implementation has finished milestones M1, the single-fiber core, M2, the runtime, M3, AOT output and the build cache, M4, the JavaScript backend, and M5, the tooling: `cheby check`, `run`, `test` and `repl` work through a Cranelift JIT, with fibers on an M:N scheduler, channels, selectors, scopes, deadlock detection and Perceus reference counting, `cheby build --target native` writes executables, and a global cache keeps compiled modules between commands. `--target js` on `cheby build`, `run` and `test` works on Node 24 and later, Bun and browsers. `cheby fmt`, the language server `cheby lsp`, `cheby doc` and a package manager with git dependencies and a lockfile complete the toolchain. M6, the 1.0 candidate, is in progress. Breaking changes are allowed until 1.0.

## Install

On macOS on Apple silicon, or on Linux on x86-64 or aarch64 with glibc 2.36 or newer:

```sh
curl -fsSL https://github.com/cheby-lang/cheby/releases/latest/download/install.sh | sh
```

On Windows 10 version 1803 or newer, or on Windows 11, on x64 or arm64, in PowerShell:

```powershell
irm https://github.com/cheby-lang/cheby/releases/latest/download/install.ps1 | iex
```

Releases start with v0.1.0. The script puts `cheby` into `~/.cheby/bin` and adds that directory to `PATH`, in your shell's startup file or, on Windows, in your user environment. Pass options after `sh -s --`: `--nightly` installs the newest nightly, `--version 0.1.0` that release, and `--no-modify-path` leaves `PATH` alone. In PowerShell the options are `-Nightly`, `-Version 0.1.0` and `-NoModifyPath`:

```powershell
& ([scriptblock]::Create((irm https://github.com/cheby-lang/cheby/releases/latest/download/install.ps1))) -Nightly
```

Later, `cheby self update` replaces the binary with the newest release of its channel.

`cheby build` needs nothing else installed. Only a package with C code, its own or a dependency's, needs a C compiler: on macOS, install Xcode's command line tools with `xcode-select --install`. On Linux, install `gcc` or `clang`. On Windows, install Visual Studio's Build Tools with the C++ workload and build in its developer prompt.

An executable for Windows needs libraries of Microsoft. The first such build, on any system, asks you to accept Microsoft's licence terms and downloads them from Microsoft.

Every archive on the [releases page](https://github.com/cheby-lang/cheby/releases) is listed in the release's `SHA256SUMS` and has a build-provenance attestation, which `gh attestation verify cheby-aarch64-apple-darwin.tar.gz --repo cheby-lang/cheby` checks. macOS quarantines a `cheby` downloaded with a browser; `xattr -d com.apple.quarantine cheby` clears that. On Windows, `Unblock-File cheby.exe` does the same.

To build from source with Rust:

```sh
cargo install --git https://github.com/cheby-lang/cheby --locked --features bundled-runtime cheby_cli
```

To uninstall, delete `~/.cheby` and the line that `install.sh` added to your shell's startup file, or on Windows the entry in your user `PATH`.

## A taste

```cheby
//! Prints the numbers from 1 to 100, replacing multiples of 3 with
//! "Fizz", multiples of 5 with "Buzz" and multiples of both with
//! "FizzBuzz".

import std::io

fn main() {
  // There are no loops, so a local function counts by calling itself.
  // The recursive call is in tail position, so the stack does not grow.
  fn count(n) {
    case {
      n > 100 => Nil
      _ => {
        io::println(fizzbuzz(n))
        count(n + 1)
      }
    }
  }
  count(1)
}

fn fizzbuzz(n: Int) -> String {
  case n % 3, n % 5 {
    0, 0 => "FizzBuzz"
    0, _ => "Fizz"
    _, 0 => "Buzz"
    _, _ => "{n}"
  }
}

test "multiples of both are FizzBuzz" {
  assert fizzbuzz(15) == "FizzBuzz"
}
```

## Core ideas

- **One way to do each thing:** no loops and no `if`. Iteration is recursion with guaranteed tail calls, and branching is `case`.
- **Immutable everywhere:** no mutable escape hatch. Long-lived state lives in fibers.
- **No function coloring:** stackful fibers on an M:N scheduler with structured concurrency. There is no `async`/`await`.
- **Deterministic memory:** Perceus-style reference counting instead of a tracing GC.
- **Same results on every target:** native and JavaScript share semantics.
- **Tooling ships with the language:** one `cheby` binary includes the compiler, REPL, test runner, formatter, language server, doc generator and package manager.
- **Documentation that is tested:** the examples in doc comments run as tests with `cheby test`, and `cheby doc` writes them into the HTML pages of a package.
- **Fast compiles:** type-checking a module needs only the interfaces of its dependencies.

The [overview](docs/spec/01-overview.md) lists what Cheby has, what it deliberately leaves out, and why.

## Repository layout

| Path                                              | Contents                                                |
| ------------------------------------------------- | ------------------------------------------------------- |
| [`docs/spec/`](docs/spec/README.md)               | The language specification                              |
| [`docs/stdlib/`](docs/stdlib/README.md)           | The standard-library specification                      |
| [`docs/decisions/LOG.md`](docs/decisions/LOG.md)  | The decision log (`D-NNN`), cited throughout the spec   |
| [`docs/adr/`](docs/adr/)                          | Architecture decision records for the major choices     |
| [`docs/plan/`](docs/plan/README.md)               | Implementation plan, milestones M0-M7                   |
| [`docs/examples/`](docs/examples/)                | 37 example programs with goldens, the conformance suite |
| [`docs/diagnostics/`](docs/diagnostics/README.md) | Explanations of diagnostic codes, for `cheby explain`   |
| [`docs/guide/trust.md`](docs/guide/trust.md)      | What `cheby verify` guarantees, and what it trusts      |
| [`crates/`](crates/)                              | The compiler, runtime and tools, one Cargo workspace    |
| [`std/`](std/)                                    | The standard library's Cheby sources and JS kernels     |
| [`runtime-js/`](runtime-js/)                      | The JavaScript runtime                                  |
| [`tests/`](tests/)                                | Conformance, UI, REPL and language server harnesses     |
| [`xtask/`](xtask/)                                | Developer commands, run as `cargo xtask`                |
| [`dist/`](dist/)                                  | The installers and the configuration of the notices     |

## Shell completion

`cheby completions <shell>` prints a script that turns completion of `cheby` on in bash, zsh, fish, elvish or PowerShell. Run it when the shell starts, so that the script always fits the `cheby` on your `PATH`:

| Shell      | Line for the shell's startup file                                 |
| ---------- | ----------------------------------------------------------------- |
| bash       | `eval "$(cheby completions bash)"`                                |
| zsh        | `source <(cheby completions zsh)`, after `compinit`               |
| fish       | `cheby completions fish \| source`                                |
| elvish     | `eval (cheby completions elvish \| slurp)`                        |
| PowerShell | `cheby completions powershell \| Out-String \| Invoke-Expression` |

Tab then completes the commands and their flags, and what `cheby` finds in the working directory: diagnostic codes for `cheby explain`, the package's module paths for `cheby run`, `cheby build` and `cheby test --module`, test names for `cheby test`, `.cheby` files, and modules and items for `cheby doc`, such as `cheby doc list::ma`.

Completion was tried in zsh, fish and bash 3.2 and 5.2. In elvish only the script's answers were checked, and PowerShell was not tried.

## Debugging

`cheby build --debug-info` writes the variables of a program with their types into the executable, and with them the formatters that print Cheby's values. What a debugger needs to load them:

| Debugger                   | Setting                                                                                             |
| -------------------------- | --------------------------------------------------------------------------------------------------- |
| gdb                        | `add-auto-load-safe-path DIR` in `~/.gdbinit`, with the directory of the executable                 |
| lldb on macOS              | `settings set target.load-script-from-symbol-file true` in `~/.lldbinit`                            |
| lldb on Linux              | `cheby debugger-script lldb > ~/cheby.py`, then `command script import ~/cheby.py` in `~/.lldbinit` |
| Visual Studio, WinDbg, cdb | none                                                                                                |

## Editor support

- [tree-sitter-cheby](https://github.com/cheby-lang/tree-sitter-cheby): tree-sitter grammar and highlight queries
- [zed-cheby](https://github.com/cheby-lang/zed-cheby): Zed extension

## Language server

`cheby lsp` is the language server. It speaks LSP 3.17 over standard input and output. It publishes the diagnostics `cheby check` reports, as you type, and answers hover, go to definition, references, call hierarchy, workspace symbols, semantic tokens, completion, signature help, inlay hints, rename and formatting, and updates imports when you move a module file. It offers quick fixes, imports, missing `case` arms, interface stubs and rewrites of habits from other languages as code actions, and opens a diagnostic's explanation. It shows what a type satisfies, and what it nearly satisfies, in hover and in lenses above the type, and go to implementation lists the types that satisfy an interface. It offers refactors that keep the meaning and the comments: between calls and pipes, `use` and callbacks, and `case` and guards, and to extract, inline or move code. It writes a missing function from its call, and the JSON functions of a type. For an editor that runs commands, lenses run a test or `main`. It evaluates a package's constants in a child process, so hover and inlay hints show their values. Memory marks say which updates copy, which allocations reuse a dead value, and which recursive calls are tail calls.

### Install

Install `cheby` as [above](#install), or build it from a checkout:

```sh
cargo install --path crates/cheby_cli --locked --features bundled-runtime
```

Any `cheby` on `PATH` works, or point the editor at a binary by its path.

### Zed

The [zed-cheby](https://github.com/cheby-lang/zed-cheby) extension starts the server. It is not in Zed's extension registry yet, so install it as a dev extension: clone `zed-cheby`, open the Extensions page (`cmd-shift-x`), press Install Dev Extension and choose the clone. Zed builds the extension from source, which needs Rust installed through `rustup`. The extension runs `cheby lsp` from `PATH`. To use another binary, or to change a setting, add a `cheby` entry under `lsp` in Zed's `settings.json`:

```json
{
  "lsp": {
    "cheby": {
      "binary": {
        "path": "/path/to/cheby",
        "arguments": ["lsp"]
      },
      "settings": {
        "analysis": { "debounceMs": 100 },
        "inlayHints": { "parameterNames": true }
      }
    }
  },
  "inlay_hints": { "enabled": true }
}
```

Zed shows no inlay hints until `inlay_hints.enabled` is `true`. The server's settings can also go in `initialization_options`, with the same shape. A key in `settings` wins over the same key there.

### Settings

Every setting sits in one `cheby` object, so `analysis.debounceMs` is written `{ "analysis": { "debounceMs": 100 } }`. A value of the wrong type is ignored with a warning in the server's log, and the key keeps its earlier value.

| Setting                         | Default    | What it does                                                                |
| ------------------------------- | ---------- | --------------------------------------------------------------------------- |
| `analysis.target`               | `null`     | Check for `"native"` or `"js"` only, as `cheby check --target` does         |
| `analysis.debounceMs`           | `40`       | The quiet time after an edit before the server checks again, 0 to 1000      |
| `analysis.requestWaitMs`        | `10000`    | How long a request waits for the check of its text, 100 to 60000            |
| `completion.autoImport`         | `true`     | Offer the items of modules the file does not import, with the import        |
| `completion.typeDriven`         | `true`     | Rank items of the expected type first, and offer functions after `xs.`      |
| `inlayHints.enable`             | `true`     | Every inlay hint                                                            |
| `inlayHints.letTypes`           | `true`     | The type after a `let` of one name                                          |
| `inlayHints.patternBinders`     | `true`     | The type after each name of a destructuring `let`                           |
| `inlayHints.useBinders`         | `true`     | The type after each `use` binder                                            |
| `inlayHints.closureTypes`       | `true`     | A closure's parameter and result types                                      |
| `inlayHints.localFnTypes`       | `true`     | A local `fn`'s parameter and result types                                   |
| `inlayHints.pipeStages`         | `true`     | The type after each stage of a multi-line pipeline                          |
| `inlayHints.dyn`                | `true`     | An implicit `dyn` conversion                                                |
| `inlayHints.parameterNames`     | `false`    | `name: ` before a literal argument                                          |
| `inlayHints.constants`          | `false`    | A constant's current value after its initializer                            |
| `constants.evaluate`            | `true`     | Evaluate constants, for hover and the back-end diagnostics                  |
| `constants.childTimeoutSeconds` | `60`       | The time limit of one evaluation, 1 to 3600                                 |
| `semanticTokens.enabled`        | `true`     | Colour names by what they are, over the editor's highlighting               |
| `diagnostics.explainLinks`      | `true`     | Link each diagnostic's code to its explanation                              |
| `lenses.enable`                 | `true`     | Every code lens                                                             |
| `lenses.interfaces`             | `true`     | What a type satisfies and nearly satisfies, above it                        |
| `lenses.provides`               | `false`    | What a function makes satisfy what, above it                                |
| `ownership.enabled`             | `true`     | The memory marks, in hover, hints and lenses                                |
| `ownership.inlays`              | `"misses"` | Copies and missed reuses as hints; `"all"` for every fact, or `"off"`       |
| `ownership.tail`                | `"all"`    | Tail-call hints in call cycles; `"notTail"` for the misses only, or `"off"` |
| `ownership.lens`                | `"hot"`    | Counts above functions that copy or miss; `"all"` for each, or `"off"`      |
| `clientCommands`                | `[]`       | Show run lenses for `cheby.runTest` and `cheby.runMain`                     |

### Tips

- If no list appears after `::`, as after accepting a module's name, type the first letter of the item you want, and the module's items are listed.
- Zed asks for no signature while a completion's placeholders are active. Run `editor: show signature help` (`editor::ShowSignatureHelp`) from the command palette, or bind it to a key, to show it then.
- A file of this repository's `std/` is checked as a module of the standard library, from the files of your checkout. Point `binary.path` at this worktree's own build, `target/debug/cheby`, so the compiler matches the `std/` it checks. When the session starts and they differ, the server warns, and a rebuild clears an error that only the older compiler gives.
- Zed shows no code lenses until its `code_lens` setting is `"on"`, and no inlay hints until `inlay_hints.enabled` is `true`.
- "Apply all sure fixes" has the kind `source.fixAll.cheby`, so an editor can run it on save.
- A file of a path dependency shows in the packages that read it once it is saved.
- Memory marks are read once the package first checks clean, then after each save. Those of a function you edit are hidden until the next save.
- Constants are evaluated once the package first checks clean, then after each save that changes it. Hover marks a value that may be out of date, and says why a constant has no value.

### Known issues

- An unpaired `"` while typing marks string errors down the rest of the file until it is closed.

## License

The compiler, runtime and standard library are dual-licensed under MIT and Apache-2.0 (D-089).
