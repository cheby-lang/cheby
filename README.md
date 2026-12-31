# Cheby

[![CI](https://github.com/cheby-lang/cheby/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/cheby-lang/cheby/actions/workflows/ci.yml?query=branch%3Amain+event%3Apush)
[![Nightly](https://github.com/cheby-lang/cheby/actions/workflows/nightly.yml/badge.svg?branch=main&event=schedule)](https://github.com/cheby-lang/cheby/actions/workflows/nightly.yml?query=branch%3Amain+event%3Aschedule)
[![Miri](https://github.com/cheby-lang/cheby/actions/workflows/miri.yml/badge.svg?branch=main&event=schedule)](https://github.com/cheby-lang/cheby/actions/workflows/miri.yml?query=branch%3Amain+event%3Aschedule)

Cheby is a statically typed, expression-oriented programming language with immutable data, lightweight fibers and deterministic memory management. Its syntax is inspired by Rust, its semantics by Gleam and Erlang, and its concurrency by Go. Programs compile to native code through Cranelift and to JavaScript.

> **Status:** pre-1.0. Cheby is ready to try, but the language specification is a draft, and breaking changes are allowed until 1.0.

## Install

On macOS on Apple silicon, or on Linux on x86-64 or aarch64 with glibc 2.36 or newer:

```sh
curl -fsSL https://github.com/cheby-lang/cheby/releases/latest/download/install.sh | sh
```

On Windows 10 version 1803 or newer, or on Windows 11, on x64 or arm64, in PowerShell:

```powershell
irm https://github.com/cheby-lang/cheby/releases/latest/download/install.ps1 | iex
```

Then create and run a package:

```sh
cheby new hello
cd hello
cheby run
```

[Installing Cheby](docs/guide/installing.md) covers nightlies, updates, shell completion, building from source and uninstalling.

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

There are 37 more programs in [`docs/examples/`](docs/examples/).

## Core ideas

- **One way to do each thing:** no loops and no `if`. Iteration is recursion with guaranteed tail calls, and branching is `case`.
- **Immutable everywhere:** no mutable escape hatch. Long-lived state lives in fibers.
- **No function coloring:** stackful fibers with structured concurrency. There is no `async`/`await`.
- **Deterministic memory:** reference counting instead of a tracing garbage collector.
- **Same results on every target:** native and JavaScript share semantics.
- **Tooling ships with the language:** one `cheby` binary includes the compiler, REPL, test runner, formatter, language server, documentation generator and package manager.

The [language overview](docs/spec/01-overview.md) lists what Cheby has, what it deliberately leaves out, and why.

## Documentation

**Using Cheby**

- [Installing Cheby](docs/guide/installing.md)
- [Cheby in your editor](docs/guide/editors.md): Zed, other editors and the language server's settings
- [Debugging](docs/guide/debugging.md) with gdb, lldb and Visual Studio
- [What `cheby verify` guarantees](docs/guide/trust.md), and what it trusts
- [Writing Cheby, for coding agents](docs/guide/agents.md), which `cheby guide` prints

**Reference**

- [Language specification](docs/spec/README.md)
- [Standard library](docs/stdlib/README.md)
- [Diagnostic codes](docs/diagnostics/README.md), which `cheby explain` prints

## Working on Cheby

The compiler, runtime and tools are one Cargo workspace. [`crates/README.md`](crates/README.md) describes the crates, [`AGENTS.md`](AGENTS.md) the repository's layout, rules and commands, and [`docs/plan/`](docs/plan/README.md) what is done and what comes next. Every design decision is in the [decision log](docs/decisions/LOG.md).

## License

The compiler, runtime and standard library are dual-licensed under [MIT](LICENSE-MIT) and [Apache-2.0](LICENSE-APACHE) (D-089).
