# 11. Errors and panics

Cheby has two kinds of failure (D-018, ADR-0008):

- **Recoverable errors** are ordinary values of type `Result<T, E>` or `Option<T>`. They are handled with `case` and `use`.
- **Panics** are for bugs and unrecoverable situations. A panic unwinds the current fiber, not the whole program, and surfaces as an `Err` at the enclosing scope ([§11.7](#117-panics-and-fibers)).

There are no exceptions, no `try`/`catch`, and no `?` operator (D-018).

## 11.1 Result and Option

Both types are built-in ADTs in the prelude (D-091, D-112):

```cheby
pub exposed type Result<T, E> {
  Ok(T),
  Err(E),
}

pub exposed type Option<T> {
  Some(T),
  None,
}
```

Their constructors use the Rust names `Ok`/`Err` and `Some`/`None` (D-091). Functions over them live in `std::result` and `std::option`, which must be imported ([§7.6](07-modules-and-packages.md#76-prelude)).

There is no `null`. A value that may be absent has type `Option<T>`.

## 11.2 Propagating errors with use

Early return on error is written with `use` and an ordinary library function (D-018, D-023). `result::try` takes a `Result` and a callback. It calls the callback with the value when the result is `Ok`, and returns the `Err` unchanged otherwise:

```cheby
// in std::result
pub fn try<T, E, U>(r: Result<T, E>, next: fn(T) -> Result<U, E>) -> Result<U, E> {
  case r {
    Ok(value) => next(value)
    Err(e) => Err(e)
  }
}
```

With `use`, a sequence of fallible steps reads top to bottom:

```cheby
fn load_user(id: String) -> Result<User, AppError> {
  use key <- result::try(parse_id(id))
  use row <- result::try(db::find(key))
  decode_user(row)
}
```

Because shadowing is not allowed, every step needs its own name (D-051, ADR-0021).

Converting between error types is done with ordinary functions such as `result::map_error`. There is no implicit conversion.

The same pattern works for `Option` with `option::then`, and for any other callback-taking function ([§5.10](05-expressions.md#510-use)).

A step that fails with an error of the function's own, and does not need the value that failed, can use `guard` or `let guard` instead ([§5.18](05-expressions.md#518-guard-statements)) (D-1340):

```cheby
fn find_user(users: Map<String, User>, id: String) -> Result<User, AppError> {
  guard id != "" else {
    Err(EmptyId)
  }
  let guard Some(user) = map::get(users, id) else {
    Err(UnknownUser)
  }
  Ok(user)
}
```

## 11.3 Unwinding

When a fiber panics or is cancelled, it **unwinds**: its stack frames are removed from the innermost outwards, and for each frame the runtime releases the references the frame holds (D-733, ADR-0061). Unwinding stops at the `scope` or `timeout` call that catches the panic or that the cancellation targets, because scope bodies and timeout functions run on the calling fiber ([§10.3](10-concurrency.md#103-scopes), [§10.7](10-concurrency.md#107-cancellation)). Otherwise it removes every frame and the fiber ends (D-665, D-667). As a consequence:

- no memory held by the fiber leaks because of a panic,
- the drop function of every handle whose last reference is released runs ([§9.5](09-memory-model.md#95-handles-and-drop-functions)),
- channels whose last `Sender` or `Receiver` was held by the fiber close ([§10.5.3](10-concurrency.md#1053-closing)).

User code cannot run during unwinding, except for handle drop functions. There is no `finally` and no `defer` (ADR-0029).

On native targets, unwinding propagates a flag through returns: a frame that unwinds runs the cleanup code of its mid-level IR and returns to its caller, which tests for the unwinding after each call that may unwind (D-698, D-733). On the JS target, a panic and a cancellation are JS exceptions that the runtime throws, and a function has cleanup code only where it owns a handle or is a catch point (D-2279). The garbage collector reclaims ordinary memory, and the JS backend still releases handles at the same points ([§9.8](09-memory-model.md#98-memory-on-the-js-target)).

_Note:_ the mechanism releases the same references at the same points as any other would, so it does not change what a program can observe. The reference implementation measured it against Cranelift `try_call` landing pads before choosing it (D-702, ADR-0061).

## 11.4 let assert

```ebnf
let_assert_stmt = "let" "assert" pattern [ ":" type ] "=" expr [ "as" expr ] ;
```

`let assert` binds with a **refutable** pattern (D-068). If the value matches, the pattern's names are bound for the rest of the block, as with `let`. If it does not match, the fiber panics. A mismatch that is not a bug is written with `let guard` ([§5.18](05-expressions.md#518-guard-statements)).

```cheby
let assert Ok(config) = load_config("app.toml")
let assert [first, ..] = arguments
```

The panic report includes the source location, which is the start of the pattern (D-570). Its message is `` `let assert` pattern did not match ``, followed by the line `value: <debug text>`, indented by two spaces, with the debug-printed value that failed to match (D-528).

An optional custom message follows `as`. It is an expression of type `String`, evaluated only when the match fails. The first line of the panic message is then `` `let assert` pattern did not match: `` followed by the custom message, and the value line still follows (D-159, D-528):

```cheby
let assert Some(user) = find_user(id) as "user {id} must exist"
```

_Example:_ when `id` is `7` and `find_user` returns `None`, the panic message is:

```
`let assert` pattern did not match: user 7 must exist
  value: None
```

A `let assert` whose pattern is irrefutable is a warning, since a plain `let` would do (D-159). Irrefutability follows the syntactic list of [§6.1](06-patterns.md#61-pattern-syntax), so `let assert True | False = b` does not warn (D-509).

## 11.5 assert

```ebnf
assert_stmt = "assert" expr [ "as" expr ] ;
```

`assert expr` evaluates an expression of type `Bool` and panics if it is `False` (D-096). It may be used anywhere a statement may appear, not only in tests (D-096). A condition that may fail without a bug is written with `guard` ([§5.18](05-expressions.md#518-guard-statements)).

A failed `assert e` has the panic message `assertion failed: <source text of e>`. When `e` is a comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`), two more lines follow with the debug-printed values of both operands, labelled `left:` and `right:`. The labels are right-aligned, so `left:` is indented by two spaces and `right:` by one (D-096, D-528). The panic is located at the start of `e`, not at the `assert` keyword (D-570).

An optional custom message follows `as`. It is an expression of type `String`, evaluated only when the assertion fails. It replaces the source text in the first line, and the operand lines of a failing comparison still follow (D-160, D-528):

```cheby
assert list::length(items) == 3 as "expected one item per slot"
```

_Example:_ when `items` has two elements, the panic message is:

```
assertion failed: expected one item per slot
  left: 2
 right: 3
```

Without the custom message, its first line is `assertion failed: list::length(items) == 3`.

```cheby
test "parse numbers" {
  assert int::parse("42") == Ok(42)
  assert list::is_empty([])
}
```

Assertions are never removed from release builds.

## 11.6 panic and todo

`panic` and `todo` are keyword expressions of type `Never` ([§3.10](03-types.md#310-never)), so they can be used where any type is expected ([§3.12.5](03-types.md#3125-expected-types-and-conversions)) (D-068, D-161, D-235).

```ebnf
panic_expr = "panic" [ "as" expr ] ;
todo_expr  = "todo" [ "as" expr ] ;
```

The optional message follows `as` and is an expression of type `String`, the same message syntax as `assert` and `let assert` (D-161).

- `panic` or `panic as "computation failed"` panics the current fiber with the given message, or a default one (D-068, D-161).
- `todo` or `todo as "area of a dot"` marks unfinished code. The compiler emits a warning for every `todo` it compiles (D-068). At run time, reaching a `todo` panics with a message saying that the code is not implemented.

```cheby
fn area(shape: Shape) -> Float {
  case shape {
    Circle { radius } => 3.14159 * radius * radius
    Rect { width, height } => width * height
    Dot => todo as "area of a dot"
  }
}
```

Every panic report includes the source location where the panic started. Its message is the text after the `panicked at …:` line, without the location, and it is what a `fiber::Panic` carries as its message (D-473). A panic is reported on standard error, after standard output has been flushed, as two lines in the form rustc uses: `panicked at path:line:column:`, with the path and position as in diagnostics ([§13.8](13-tooling.md#138-diagnostics-and-warnings)), then the message (D-449). For example, reaching the `todo` above in `src/main.cheby` prints:

```
panicked at src/main.cheby:5:12:
not implemented: area of a dot
```

A panic is reported where its unwinding ends, so that a panic that is caught prints nothing (D-701):

- A panic that ends the root fiber running `main`, the root of a REPL entry or a detached fiber is reported on standard error once the fiber has unwound ([§10.4](10-concurrency.md#104-detached-fibers), [§10.10](10-concurrency.md#1010-program-entry-and-exit), [§13.5.4](13-tooling.md#1354-fibers-in-the-repl)). The two lines are written together, never interleaved with other output on standard error (D-669).
- A panic that a scope or a timeout catches is not reported. It becomes the `fiber::Panic` that the scope or the timeout returns ([§10.3](10-concurrency.md#103-scopes), [§10.8](10-concurrency.md#108-timeouts)) (D-666).
- A test's panic is reported only in the test's failure block ([§13.6](13-tooling.md#136-tests)) (D-595), and a constant's panic only in the constant's compile error ([§13.9](13-tooling.md#139-compile-time-evaluation)) (D-533).

A panic raised again with `fiber::raise(p)` carries the message and location of `p`, so it is reported at its original location, and a scope that catches it returns a `Panic` that is `==` to `p` (D-1097).

`panic` without a message reports `explicit panic`, and a message given with `as` replaces it. `todo` reports `not implemented`, and `todo as m` reports `not implemented: m`. The runtime panics of [§11.8](#118-runtime-panics) report `integer overflow`, `division by zero`, `shift amount out of range`, `equality or hashing reached a function value or a handle`, `stack overflow` and `out of memory` (D-642), and the rules of scopes and `join` report `spawn into a scope that has ended` and `joined fiber failed` ([§10.3](10-concurrency.md#103-scopes)) (D-666, D-668). A foreign function that returns NULL where its result type is not an external type reports ``foreign function `<symbol>` returned null``, located at the `@external` function's declaration ([§12.5.1](12-targets-and-ffi.md#1251-native-abi)) (D-947). Failed assertions report `assertion failed` and `` `let assert` pattern did not match ``, with the details of [§11.4](#114-let-assert) and [§11.5](#115-assert) (D-449, D-528). A call of `option::expect` on `None` or of `result::expect` on an `Err` fails its `requires` clause, also when the call goes through a function value, and reports `precondition failed: ` and its message, which `result::expect` follows with `: ` and the error's `show` (D-1646, D-2788, D-2954). A property of `std::property` that fails reports the report of [§13.6.1](13-tooling.md#1361-property-tests), and the misuses of that module report the messages on its [page](../stdlib/property.md) (D-1825, D-1849).

A panic of a built-in operator is located at the start of the whole operator expression: the start of the left operand of a binary operator, and the `-` of a negation (D-570). This covers integer overflow, division by zero, a shift amount out of range, and a `==` or `!=` that reaches a function value or a handle (D-556). In `a + b * c`, an overflow of `*` is located at the start of `b`. A failed `assert e`, with or without `as`, is located at the start of its condition `e`, not at the `assert` keyword, and a failed `let assert` at the start of its pattern (D-570). The panic of `option::expect` or `result::expect` is located at the place of the call, the start of the path that names the function, as a log record is ([§4.8](04-declarations.md#48-attributes)) (D-1629, D-1647). The panic of a failing property is located at the call of `check`, `try_check`, `for_all` or `try_for_all` that ran it (D-1965). A `BigInt` division by zero is located as on `Int`: at the start of the operator expression for `/` and `%`, and at the place of the call for `bigint::div` and its siblings, where a call fails their `requires` clause (D-2787). When it is reached through a `Div` or `Rem` bound, it is located in the standard library (D-2520). _Note:_ when the standard library compares or hashes values inside a runtime kernel, as a `Map` lookup does, the reference implementation knows no Cheby location and prints `<unknown location>` in its place (D-449, D-556). An `out of memory` panic is located at `<unknown location>` too (D-642), and so are `spawn into a scope that has ended` and `joined fiber failed` (D-732). The panic for a handle from outside a case of a property, `a <kind> from outside the case was used inside it`, is located at the user's call that used the handle, found as the lines of a deadlock report are ([§10.12](10-concurrency.md#1012-cases-of-a-property)) (D-2032). Built-in code with no source, the `show` of tuples, is located at `<builtin>`, so a stack overflow inside it reports `panicked at <builtin>` (D-583).

**Backtraces.** On native targets, a program run can ask for a backtrace of the panicking fiber after each panic report that is printed, with an environment variable. The backtrace is built from the table of call sites that deadlock reports use ([§10.4](10-concurrency.md#104-detached-fibers)), so it needs no debug info ([§12.1](12-targets-and-ffi.md#121-targets)). It works the same under `cheby run`, `cheby test` and the REPL and in executables. Without the variable, panic reports are exactly as described above (D-939).

The environment variable `CHEBY_BACKTRACE` set to `1` turns the backtrace on. Unset, empty or `0` leaves it off, and any other value stops the program before `main` runs, with an error and status `1`, as for `CHEBY_THREADS` ([§10.2](10-concurrency.md#102-scheduling)). The runtime reads it once, before the program starts, and compiling never reads it (D-1038). The backtrace follows the report's two lines in the same write: the line `backtrace:`, then one line per call on the fiber's stack, innermost first, `  in <function> at <path>:<line>:<column>`. The location is that of the panic on the first line, and on every other line that of the call to the function on the line above. A function of the standard library has no location, and its line is `  in <function>`. A call that a tail call replaced has no line ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)). A call that the release profile replaced with its callee's body keeps its line, as if the call had been made, so a backtrace is the same under both profiles (D-2606). A function is named by its module path and name, and a closure by its owner's name followed by `::{fn#<n>}` (D-1039, D-1041). The backtrace of a panic raised with `fiber::raise` is the raising fiber's stack at the call of `raise`, since the original stack has unwound. Its first line is `  in std::fiber::raise`, with no location, and its second the call of `raise`, while the report's two lines keep the original location (D-1097, D-1665). A panic that a scope or a timeout catches, and a constant's panic, print no backtrace, and a test's panic prints it in the test's failure block (D-1042). The one exception is the panic that ended the reported run of a property: `std::property` catches it, and under `cheby test` its backtrace follows the property's report in the failure block ([§13.6.1](13-tooling.md#1361-property-tests)) (D-1979). That backtrace holds the frames of the property's body and of what the body called, and none of the frames of the standard library that run the case (D-1999). It is cut at the frame of the case's scope, and inward of that frame the frames of `std::property`, `std::random` and `std::fiber` go up to the first frame of other code, so a panic in a function given to a generator keeps that function's frames and those of `std::gen` (D-2009). When only those modules' frames are inward of the case's scope, the innermost stays unless it is one of `std::property`, such as `in std::fiber::raise` of a panic raised again in tail position, and when it is one of `std::property`, because tail calls replaced the body's frames, the backtrace is `backtrace:` and the line `  <no frames: tail calls replaced the body's frames>`. A walk that stops inside the body is kept whole, with its `(N more frames)` line (D-2020). The frames of `std::property` that run a machine, between the frames of `perform` or `expect` and those of the code that called the machine, are not shown either (D-2208, D-2211). When `perform` panics on a fiber of `run_parallel`'s lists and `run_parallel` raises the panic again, the backtrace is that fiber's (D-2199). When nothing but frames of those three modules is left of it, its innermost frame stays, with the walk's last line, if it is not one of `std::property`, such as `in std::fiber::raise` of a panic caught from a fiber that `perform` spawned, as the body's does, and otherwise the backtrace is `backtrace:` and the line `  <no frames: tail calls replaced perform's frames>` (D-2208, D-2213). A panic of `perform`'s own code that the list's fiber caught and raised again keeps the backtrace of the place where it was first raised (D-2214). Under the release profile a closure that inlining copied is named after the function it was written in, such as `std::gen::map::{fn#1}`, and an inlined function keeps its frame, so the cut is the same (D-2019, D-2606). Under `cheby run`, in the REPL and in an executable, that backtrace follows the report of the property's panic, which prints no backtrace of its own, so its first line is the place of that panic, not the place on the `panicked at` line (D-1990). _Note:_ the reference implementation folds runs of more than three equal lines into three and the line `(repeated <n> more times)`, prints at most 100 frame lines and then the line `(<n> more frames)`, whose counts take the singular for one, as in `(1 more frame)` and `(repeated 1 more time)` (D-2026), and prints `<called from outside Cheby code>` as the last line of a fiber that the runtime entered, and `<no frames: the panic was raised in runtime code>` for a panic raised inside the runtime's own code, such as `out of memory`. The panic of `option::expect` or `result::expect` is raised by a kernel of `std::option`, and its backtrace starts at the function that called `expect`, at that call, as the backtrace of `joined fiber failed` starts at the call of `fiber::join` (D-1040, D-1647). A foreign function's NULL result is the exception: its backtrace starts at the `@external` function's declaration (D-1039, D-1040, D-1230, D-1235).

On the JS target the variable is read and checked in the same way on Node and Bun, and a browser, which has no environment, takes it from the `env` option of `run` ([§13.1](13-tooling.md#131-the-cheby-command)). The report's two lines are the same as on native. The backtrace is the line `backtrace:` followed by the engine's own stack text, whose form is not specified and differs between hosts. Generated functions have readable names built from their paths, and a host that reads source maps shows positions in `.cheby` files (D-2280).

## 11.7 Panics and fibers

A panic affects only the fiber in which it happens (D-018):

1. The fiber unwinds ([§11.3](#113-unwinding)). If the panic happened in the body of a scope or the function of a timeout that the fiber runs, the innermost such `scope` or `timeout` call catches it and the fiber goes on. Otherwise the fiber ends (D-665).
2. The scope that catches the panic, or that the ended fiber belongs to, records it when it starts, cancels its other members, and returns `Err` describing the panic once they have all ended. The panic is not printed ([§10.3](10-concurrency.md#103-scopes)) (D-040, D-666). A timeout returns `Err(Panicked(p))` in the same way ([§10.8](10-concurrency.md#108-timeouts)).
3. If the fiber is detached, its panic is printed to standard error as a panic report and nothing else happens ([§10.4](10-concurrency.md#104-detached-fibers)) (D-669).
4. If the fiber is the root fiber running `main`, the program prints the panic and exits with status 101 ([§10.10](10-concurrency.md#1010-program-entry-and-exit), D-073, D-182).

A deadlock ([§10.4](10-concurrency.md#104-detached-fibers)) is not a panic of any fiber. No scope or timeout can catch it. Under `cheby run`, nothing unwinds, and the program exits with status `103` instead of `101`, so that scripts can tell the two apart (D-724). `cheby test` and the REPL cancel the deadlocked root's scope instead ([§10.4](10-concurrency.md#104-detached-fibers)) (D-859). A deadlock of a case of a property is the one that is caught: it fails the case, and the property's runner reports it ([§10.12](10-concurrency.md#1012-cases-of-a-property)) (D-1838).

Structured concurrency is therefore the way to recover from panics: code that must survive a failure runs its risky part in a scope and inspects the `Result` (ADR-0019).

```cheby
fn handle_request(req: Request) -> Response {
  let outcome = {
    use _scope <- fiber::scope()
    route(req)
  }
  case outcome {
    Ok(response) => response
    Err(_) => response::internal_error()
  }
}
```

## 11.8 Runtime panics

The following are panics, not undefined behavior or silent results:

| Condition                                                              | Decision               |
| ---------------------------------------------------------------------- | ---------------------- |
| integer overflow in arithmetic, negation or shifts                     | D-025, D-092           |
| integer division or remainder by zero                                  | D-069                  |
| shift by a negative amount or by the type's width or more              | D-092                  |
| an `Int` leaving the safe-integer range on JS                          | D-037                  |
| `==` or hashing reaching a function value or a handle                  | D-070, D-189, D-233    |
| a failed `let assert` or `assert`                                      | D-068, D-096           |
| a violated contract, invariant or refined alias                        | D-2339, D-2530, D-2531 |
| reaching `panic` or `todo`                                             | D-068                  |
| list index out of range, in the standard library's panicking accessors | D-039                  |
| spawning into a scope that has ended                                   | D-666                  |
| joining a failed fiber, by a joiner that is not being cancelled        | D-668                  |
| a NULL result of a foreign function whose type is not external         | D-947                  |
| a JS foreign function that throws, or whose `Promise` rejects          | D-188, D-2267          |
| stack overflow                                                         | see below              |
| an allocation that cannot be served, on native targets                 | D-642, see below       |

### 11.8.1 Stack overflow

Deep non-tail recursion can exhaust a fiber's stack. Exhausting it panics the fiber, which then unwinds like any other panic (D-094):

- On native targets, every function entry compares the stack pointer with the fiber's stack limit, in the same check as the preemption yield check (D-028, D-124, ADR-0032). When the limit is reached, the fiber panics. Overflow is detected by this check, not by per-fiber guard pages (D-124, D-678). The default limit is 8 MiB per fiber, with more for the root fiber, and a package can change both ([§10.1](10-concurrency.md#101-fibers)) (D-125, D-660).
- On the JS target, the engine's stack limit is much lower (roughly ten thousand frames), so a program may overflow on JS where it does not natively (D-094, [§12.4](12-targets-and-ffi.md#124-semantic-differences-between-targets)). When the engine reports that its stack is full, the runtime turns that error into the same panic, which unwinds, releases handles and can be caught by a scope. It is located at the innermost Cheby function in the engine's stack text that can recur, or at `<unknown location>` when the engine names none (D-2308). The stack sizes of the manifest have no effect there (D-2277, D-2278).

Tail calls never grow the stack ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)), and all standard-library functions are written so that their stack use does not depend on the size of their input (D-094).

Foreign functions do not perform the entry check. The runtime must leave enough headroom below the limit for foreign calls, or run them on a separate stack (ADR-0032).

_Note:_ the reference implementation gives the root fiber a 64 MiB stack and leaves 256 KiB of headroom below the limit (D-457). Each test gets a 64 MiB stack too, so deep recursion that works under `cheby run` also works in a test (D-596), and so does the body of each REPL entry (D-613). The `main-stack` key of the manifest's `[runtime]` table sets all three, and `fiber-stack` sets the stack of other fibers ([§13.3](13-tooling.md#133-manifest)) (D-660). After an overflow, the fiber unwinds within that headroom (D-700). Builds of the reference implementation with debug assertions protect the lowest page of each stack, so that foreign or runtime code that overflows below the last entry check crashes instead of corrupting memory (D-678).

### 11.8.2 Out of memory

On native targets, an allocation that cannot be served panics the running fiber with the message `out of memory`. This covers a size that overflows and a request that the system refuses, for objects, text and the results that standard-library functions such as `string::repeat` compute. It is a panic like any other, not an abort, so a REPL session and a test run survive it: `cheby run` exits with 101, `cheby test` fails the test, and the REPL unwinds the entry and continues (D-642, D-712). One case is fatal instead: if the system refuses memory while the runtime marks a value as shared after its reference count overflowed, the process ends (D-765).

On the JS target, running out of memory is the engine's fatal error, which ends the program. It is not a panic, and no scope catches it (D-2278).

A `cheby.h` function that foreign code calls ([§12.5.1](12-targets-and-ffi.md#1251-native-abi)) cannot panic in the middle of C code. When it cannot allocate, it returns NULL, and the fiber panics with `out of memory` as soon as the foreign function returns, after its result is released. Inside a drop function, where no foreign call returns to Cheby code, the failure is instead the fatal runtime error `out of memory in a drop function`, as a panic there would be ([§9.5](09-memory-model.md#95-handles-and-drop-functions)) (D-171, D-946).

During constant evaluation, a request over the memory limit, including one whose size overflows, is E0076 instead ([§13.9](13-tooling.md#139-compile-time-evaluation), D-617). A request under the limit that the system refuses is the panic, so the constant gets E0075 (D-642).

_Note:_ the reference implementation sets aside a 4 MiB reserve per process and frees it before it reports, so even complete exhaustion ends as this panic. The panic is located at `<unknown location>` (D-642).

## 11.9 Contracts

A contract ([§4.2.2](04-declarations.md#422-contracts)), an invariant ([§4.3.5](04-declarations.md#435-invariants)) and a refined alias ([§4.4.1](04-declarations.md#441-refined-aliases)) are checked in every build. `cheby run`, `cheby build`, an executable, `cheby test` and the REPL evaluate them, those of the standard library and of dependencies included, and a violated one is a panic (D-2531, ADR-0106). A build leaves out each check that `cheby verify` proved ([§13.14.7](13-tooling.md#13147-the-proof-file)) (D-2536).

- **`requires`.** A call that names a function evaluates the function's `requires` clauses in order, after the arguments and before the call. The caller evaluates them, in every package, so a failure is located at the call. An operator that a type's function implements and an interpolated value's `show` are such calls, located at the operator's expression and at the value (D-2331, D-2532, D-2953).
- **`requires` of a function value.** A function with `requires` clauses that is named as a value, a top-level or a local one, gives a value that evaluates the clauses on the arguments of each call and then tail-calls the function. So no call through a function value skips a clause, wherever the value went: into data, to a function of the standard library, to a fiber or to foreign code. A failure is located where the function is named, since a call through a value cannot give its location (D-2950, D-2951). The arguments that a `_` capture or a closure passes are checked at the call that it writes.
- **`ensures`.** When a call of a function returns, the function's `ensures` clauses are evaluated in order, with the arguments of that call, in every package (D-2532). A function that calls itself in tail position checks once, when the outermost call returns, against that call's arguments (D-2333), and so does one whose self calls are modulo cons ([§5.15.4](05-expressions.md#5154-tail-calls-modulo-cons)) (D-2625). A function that returns through a tail call to another function or to a function value does not check its `ensures` clauses on that return ([§5.15.3](05-expressions.md#5153-guaranteed-tail-calls)) (D-2533).
- **Invariants.** Each construction of a value of a type that has an invariant, by a constructor or a record update, evaluates the invariant on the new value, in every package (D-2335, D-2531). A record update through a field path constructs a value of each type on the way ([§5.11.2](05-expressions.md#5112-record-update)) (D-2894). A unit constructor builds its value at each use (D-2627). A value that a call modulo cons builds in place is checked once the outermost call's value is complete, from the innermost value out ([§5.15.4](05-expressions.md#5154-tail-calls-modulo-cons)) (D-2717).
- **Interfaces.** A call through a bound or a `dyn` value checks the clauses and the refined aliases of the interface function, in the entry of its function package. Where `cheby verify` proved the pair of the type and the interface, it checks only what the interface requires of the caller ([§8.5](08-interfaces.md#85-calling-interface-functions)) (D-2573, D-2576, D-2992). It checks the `requires` clauses of the type's own function too, which may ask for more than the interface's does ([§8.2](08-interfaces.md#82-satisfaction)) (D-2952).
- **Refined aliases.** A refined alias adds the checks of [§4.4.2](04-declarations.md#442-where-a-refined-alias-is-checked) and [§4.4.3](04-declarations.md#443-inside-data-and-function-types), each with the rules of the check it stands for (D-2523 to D-2528).
- **Order.** A function checks the refined aliases of its parameters, in the order of the parameters, before its written `requires` clauses, and its written `ensures` clauses after the refined alias of its return type. A construction checks the refined aliases of its fields, in the order of the fields, before the type's invariant. A written clause may then rely on a refinement (D-2555).
- **Effects.** A contract, an invariant and the condition of a refined alias must not reach a foreign function other than those a constant may use ([§13.9](13-tooling.md#139-compile-time-evaluation)), directly or through the functions they call. Such a reach is a compile error. The compiler finds it from the call graph, and a module's interface records, for each function, whether it can reach such a foreign function, so the check reads only interfaces ([§13.12.3](13-tooling.md#13123-interface-artifacts-and-recompilation)) (D-2534). The rule covers conditions, not messages: a message after `as` is evaluated only once its check has failed, so it may reach any function (D-2839). A panic raised while a condition is evaluated, such as an overflow, is that panic.
- **Checks inside a check.** While a clause, an invariant or the condition of a refined alias is evaluated, the calls it makes check their own contracts, invariants and refined aliases, and the calls inside those checks check nothing. So a law that calls its own function, such as `Compare`'s ([§8.7](08-interfaces.md#87-operator-interfaces)), ends after one level: its calls on `Self` reach the type's own function, without the interface's checks (D-2863). A call at that depth is the only one that skips a `requires` clause, and what it returns decides nothing but the verdict of the check around it (D-2957). `cheby verify` proves the obligations of every level, and takes nothing from a check that does not run at one of them ([§13.14.2](13-tooling.md#13142-verified-modules-and-assumptions)) (D-2575, D-3050). The pair of a type whose function compares values of another type is proved only when the pair of that type is, since the check of the other type's law does not run inside the check of the first (D-3044). The level belongs to the fiber that makes the checks, and a fiber starts at none (D-2623, D-2896). A `fiber::scope` or `fiber::timeout` that catches a failed check, or ends one that waits, goes on at the level it was opened at, so the checks after it run as before (D-2895).

An interface's clause that would reach such a foreign function through the function of one type is not checked for that type, and is no error ([§8.1](08-interfaces.md#81-declaration)) (D-2574).

A call through a function value or a `dyn` value inside a contract, an invariant or the condition of a refined alias counts as reaching such a foreign function, since the compiler cannot know which function the value holds. A contract that needs the call can name the function instead (D-2557).

What a function reaches can depend on what it is given (D-2780). A call through a bound reaches the functions of the type that the call supplies, and a call of the function value that a parameter holds reaches what the call passes, though in a clause such a call can reach any function, since the clause holds for every value. A closure written at the call, a local function and a function named by its path are followed, and any other function value can reach any function. A function named as a value counts as called. The kernels that a constant may use count as calling every function value and every bound they are given. So `list::all(items, fn(item) { item > 0 })` may stand in a contract, and `list::all(items, check)`, with `check` a parameter of the function, may not.

A clause may call through the bounds of its function's type parameters, as `requires is_sorted(items)` does in a function over `T: Compare` whose `is_sorted` compares the items. The type is known only at a call, so a call that gives such a function a type whose functions for the bound can reach such a foreign function is the compile error, at the call (D-2781).

The built-in `==` and `!=`, hashing and debug printing are the language's own operations and reach nothing, on any type. A `decreases` clause, which no build evaluates, reaches nothing, while a message after `as` counts, since a failed check evaluates it (D-2783).

| Clause      | First line of the message      | Located at                                                              |
| ----------- | ------------------------------ | ----------------------------------------------------------------------- |
| `requires`  | `precondition failed: <text>`  | the call, or for a function value the place where the function is named |
| `ensures`   | `postcondition failed: <text>` | the start of the clause's condition                                     |
| `invariant` | `invariant failed: <text>`     | the constructor call or record update                                   |

A failed check of a refined alias has the message of the check it stands for (D-2530):

| Where the refined alias is written                                         | First line of the message      |
| -------------------------------------------------------------------------- | ------------------------------ |
| a parameter type, a wrapper's parameter, an interface function's parameter | `precondition failed: <text>`  |
| a return type, an interface function's return type                         | `postcondition failed: <text>` |
| a field type                                                               | `invariant failed: <text>`     |
| the type of a `let` or of a closure's parameter                            | `assertion failed: <text>`     |

A failed check of a parameter is located at the call, or where the function is named as a value, and one of a field at the constructor call or record update, as the clauses they stand for are (D-2528).

A failed check of a call through an interface is located in the interface: a clause at the start of its condition, and a refined alias, or a wrapper's, at the type the interface wrote, since the entry of the function package that checks it serves every call (D-2862). For the same reason, a `requires` clause of the type's own function that fails in such a call is located at the start of its condition, and a refined alias of its parameters at the type that the function wrote (D-2952). Every other failed check is located at the type that the program wrote: the return type, the type annotation of the binding or of the closure's parameter, or, for a wrapper's argument, the function type that the value crossed, since a call through a function value cannot give its location. A wrapper made for a field fails at the constructor call or record update, as the field's own check does (D-2554, D-2821).

For a clause, `<text>` is the source text of the condition, or the message after `as`, which is evaluated only when the check fails. For a refined alias, it is the alias's name, `: ` and the source text of its condition, as in `Port: p > 0 && p < 65_536`, or the message after `as`. When the condition is a comparison, the `left:` and `right:` lines of [§11.5](#115-assert) follow (D-2339).

A check inside data adds a last line, ` value: <path>`, with the path from the value that failed out to what the place checks, such as ` value: element 3 of ports` (D-2530, D-2721). Each step names a part of the value, where `<d>` is its debug text ([§3.13](03-types.md#313-equality-hashing-and-debug-printing)):

| Step                                     | The part                                        |
| ---------------------------------------- | ----------------------------------------------- |
| `element <i>`                            | an element of a `List`, counted from 0          |
| `member <d>`                             | a member of a `Set`                             |
| `key <d>`                                | a key of a `Map`                                |
| `the value at key <d>`                   | a value of a `Map`                              |
| `field <i>`                              | a field of a tuple, counted from 0              |
| `field <name> of <C>`, `field <i> of <C>` | a field of the constructor `C` of a named type |

The path ends with what the place checks: the parameter's name, or `the argument` for a pattern, `the result`, the field's name, or `field <i> of <C>` for a positional field, the binding's name, or `the value` for a pattern, and the constant's name. A failure of the checked value itself adds no line.

_Example:_ with the `clamp` of [§4.2.2](04-declarations.md#422-contracts), a call `clamp(5, 10, 0)` panics with:

```
precondition failed: low <= high
  left: 10
 right: 0
```

Inside a case of a property a violated `requires` fails the case. `property::assume` is the way to skip a case (D-2342).

A function of the standard library that panics for an argument states the condition as a `requires` clause, which its page shows as **Requires** (D-2341). Every build reports such a call at the call, as a failed precondition (D-2531). The integer types' `div` and `rem` carry `requires b != 0` too (D-2786). The clause of `option::expect` and of `result::expect` has the caller's message after `as`, so a failure reads `precondition failed: <message>` (D-2788). Such a function named as a value checks its clause at each call, as any function does (D-2950, D-2954). The operators `/` and `%`, and a call of `div` or `rem` through a bound, keep the function's own panic, `division by zero` (D-2786, D-2787). The standard library states no condition on overflow, which stays a rule of the language ([§13.14.5](13-tooling.md#13145-the-standard-library)) (D-2544).
