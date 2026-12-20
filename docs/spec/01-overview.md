# 1. Overview

Cheby is a statically typed, expression-oriented programming language with immutable data, lightweight fibers and deterministic memory management. Its syntax is inspired by Rust (D-001), its semantics by Gleam and Erlang, its concurrency by Go, and its compilation strategy by Koka and C++ toolchains. Programs compile to native code through Cranelift and to JavaScript (D-006).

This chapter is informative. It summarizes the language and points to the normative chapters.

## 1.1 Design principles

1. **One way to do each thing.** There are no loops and no `if`. Iteration is recursion, and branching is `case` (D-002).
2. **Immutability everywhere.** Every value is immutable, and there is no mutable escape hatch (D-004, D-017). Long-lived state lives in fibers that carry it through recursion.
3. **No function coloring.** Concurrency uses stackful fibers. Any function may block without changing its signature (D-003).
4. **Deterministic memory.** Memory is managed with Perceus-style reference counting, not a tracing GC. Uniquely owned values are updated in place (D-005).
5. **The same program computes the same result everywhere.** Native and JS targets share semantics. A program whose result does not depend on timing or scheduling computes the same result on every target, and a failure that happens only on JS is a panic, never a different value. Timing, scheduling and liveness may differ, because JS fibers are not preempted (D-037, D-094, D-232, [chapter 12](12-targets-and-ffi.md)).
6. **Tooling is part of the language.** One `cheby` binary ships the compiler, REPL, test runner, formatter, language server, documentation generator and package manager from v1 (D-031).
7. **Stability after 1.0.** After 1.0 the language and standard library only grow (D-075).
8. **Compile speed is a design constraint.** Cheby aims for Go-class compile times. Type-checking a module needs only the interfaces of the modules it depends on, never their function bodies, and every language feature must keep this locality rule (D-246, [§13.12](13-tooling.md#1312-build-model)). Required top-level signatures, inference local to one body, no macros and acyclic imports are what make it hold.

## 1.2 What Cheby has

| Feature                                                                                        | Chapter                                                | Decisions                      |
| ---------------------------------------------------------------------------------------------- | ------------------------------------------------------ | ------------------------------ |
| Algebraic data types as the only user-defined data type                                        | [3](03-types.md), [4](04-declarations.md)              | D-022, D-035, D-082            |
| Types opaque by default, `exposed` to publish constructors                                     | [4](04-declarations.md)                                | D-035, D-048                   |
| Exhaustive `case` with guards, multiple subjects and a subjectless form                        | [5](05-expressions.md), [6](06-patterns.md)            | D-052, D-109                   |
| Guaranteed tail calls, including mutual and indirect calls                                     | [5](05-expressions.md), [12](12-targets-and-ffi.md)    | D-015, D-120, D-861            |
| Guaranteed tail calls modulo cons, for self calls that build a value                           | [5](05-expressions.md), [12](12-targets-and-ffi.md)    | D-2244, D-2245                 |
| Gleam-style `use` for callbacks, errors and resources                                          | [5](05-expressions.md), [11](11-errors-and-panics.md)  | D-018, D-023                   |
| `guard` and `let guard` for early exit without a callback                                      | [5](05-expressions.md)                                 | D-1340                         |
| Pipe operator `\|>` and function capture `f(a, _)`                                             | [5](05-expressions.md)                                 | D-050, D-244, D-245            |
| Structural interfaces, satisfied implicitly by module functions                                | [8](08-interfaces.md)                                  | D-020, D-061, D-063            |
| Operator overloading through interfaces                                                        | [8](08-interfaces.md)                                  | D-034, D-047, D-118            |
| Reference counting with in-place reuse (Perceus), no tracing GC                                | [9](09-memory-model.md)                                | D-005, D-017, D-716            |
| Persistent collections: RRB-tree `List`, HAMT `Map` and `Set`                                  | [3](03-types.md), [9](09-memory-model.md)              | D-039                          |
| Sorted and insertion-ordered maps, sets and multimaps in the standard library                  | [3](03-types.md)                                       | D-331, D-332, D-336, D-337     |
| Fibers on an M:N scheduler, structured concurrency, channels, selectors                        | [10](10-concurrency.md)                                | D-003, D-012, D-040, D-054     |
| Scope bodies and timeouts on the calling fiber, nested cancellation                            | [10](10-concurrency.md)                                | D-665, D-667, D-1060           |
| Context values that every spawned fiber inherits                                               | [10](10-concurrency.md)                                | D-1044, D-1566                 |
| Deadlocks detected in every build, exit status 103                                             | [10](10-concurrency.md), [13](13-tooling.md)           | D-724, D-856 to D-859          |
| Compile-time evaluated constants                                                               | [4](04-declarations.md)                                | D-090                          |
| Inline `test` blocks                                                                           | [4](04-declarations.md), [13](13-tooling.md)           | D-055                          |
| Property tests with recorded choices and controlled schedules                                  | [10](10-concurrency.md), [13](13-tooling.md)           | D-1800, D-1803, D-1832         |
| Contracts, invariants and refined aliases, on functions and interfaces, checked in every build | [4](04-declarations.md), [11](11-errors-and-panics.md) | D-2328, D-2521, D-2531, D-2573 |
| Proofs with `cheby verify` that no panic is reachable, used by every build                     | [13](13-tooling.md)                                    | D-2344, D-2345, D-2536         |
| Per-target FFI through `@external` and `@target`                                               | [12](12-targets-and-ffi.md)                            | D-030, D-056                   |
| C sources and system libraries in a package, through the manifest                              | [12](12-targets-and-ffi.md), [13](13-tooling.md)       | D-940, D-941                   |
| Capabilities that a package declares and the root grants                                       | [7](07-modules-and-packages.md), [13](13-tooling.md)   | D-2496, D-2499                 |

## 1.3 What Cheby deliberately does not have

Each of these is a decision, not an omission. Proposals to add them should first read the cited decision.

| Absent feature                     | Instead                                             | Decision               |
| ---------------------------------- | --------------------------------------------------- | ---------------------- |
| `for`, `while`, `loop`             | Recursion with guaranteed tail calls, library folds | D-002, ADR-0001        |
| `if` / `else`                      | `case`, including subjectless `case { … }`          | D-002, D-109           |
| `return`                           | `guard`, `let guard`, `use` and `case`              | D-1340, ADR-0075       |
| Mutable variables, cells or arrays | Immutable values, fiber-held state, Perceus reuse   | D-017, ADR-0007        |
| Shadowing (`let x = x + 1`)        | A new name for each step                            | D-051, D-062, ADR-0021 |
| Methods and `impl` blocks          | Module functions and `\|>`                          | D-061, ADR-0023        |
| Traits with explicit `impl`        | Structural interfaces                               | D-020, ADR-0010        |
| The `?` operator and exceptions    | `Result`, `Option` and `use`                        | D-018, ADR-0008        |
| `async`/`await`                    | Stackful fibers                                     | D-003, ADR-0002        |
| Macros and derive annotations      | Built-in equality, hashing and debug printing       | D-057, ADR-0022        |
| Semicolons                         | Newline-separated statements                        | D-051                  |
| Labelled arguments                 | Positional arguments                                | D-066                  |
| Block comments                     | `//` line comments                                  | D-078                  |
| `null`                             | `Option<T>`                                         | D-091                  |

## 1.4 A first look

A complete program that counts words in a file:

```cheby
//! Prints how often each word appears in input.txt.

import std::io
import std::list
import std::map
import std::result
import std::string

fn main() -> Result<Nil, io::Error> {
  use text <- result::try(io::read_file("input.txt"))
  text
  |> string::split(_, " ")
  |> count_words
  |> map::to_sorted_list
  |> list::each(_, print_entry)
  Ok(Nil)
}

fn count_words(words: List<String>) -> map::Map<String, Int> {
  list::fold(words, map::new(), fn(counts, word) {
    map::upsert(counts, word, fn(previous) {
      case previous {
        Some(n) => n + 1
        None => 1
      }
    })
  })
}

fn print_entry(entry: (String, Int)) {
  let (word, count) = entry
  io::println("{word}: {count}")
}
```

Recursion replaces loops. A local function can carry the loop state:

```cheby
fn sum(numbers: List<Int>) -> Int {
  fn step(acc, rest) {
    case rest {
      [] => acc
      [first, ..tail] => step(acc + first, tail)
    }
  }
  step(0, numbers)
}
```

Fibers run inside scopes. The scope waits for its children, and a panic in any child surfaces as an `Err`:

```cheby
import std::fiber

fn parallel_sum(left: List<Int>, right: List<Int>) -> Result<Int, fiber::Panic> {
  use scope <- fiber::scope()
  let a = fiber::spawn(scope, fn() { sum(left) })
  let b = fiber::spawn(scope, fn() { sum(right) })
  fiber::join(a) + fiber::join(b)
}
```

_Note:_ the standard-library functions in these examples, such as `fiber::spawn`, `fiber::join` and `map::upsert`, are those of the [standard-library specification](../stdlib/README.md), which fixes the names of the fiber, channel and selector API (D-220, D-646, [chapter 10](10-concurrency.md)).

## 1.5 Implementation architecture (informative)

The reference implementation is written in Rust (D-010). A single mid-level IR feeds three backends (D-019):

- the Cranelift JIT, used by `cheby repl` and `cheby run`,
- Cranelift object output for ahead-of-time native binaries,
- a JavaScript emitter producing ES modules.

There is no interpreter tier. Generic code uses a uniform boxed representation, with small integers tagged and unboxed (D-021).

Each module is compiled separately into an interface artifact and cached code. The JIT and the object output take the same cached code, so an executable runs what `cheby run` runs (D-914, D-915). A module is recompiled when it changes, and its dependents only when an interface they use changes, or, inside a package, when the borrow mask of a package-visible function they call changes (D-812). Debug builds specialize and inline only within a module, and release builds may also specialize and inline across modules within a budget (D-249, D-251). The build model is described in [§13.12](13-tooling.md#1312-build-model).

## 1.6 Stability and licensing

Before 1.0, any part of this specification may change. From 1.0 on, changes are additive only, with no editions (D-075). The compiler, runtime and standard library are dual-licensed under MIT and Apache-2.0 (D-089).
