# `std::property`

Property tests (D-1800). A **property** runs a body many times, each time on values drawn from the generators of [`std::gen`](gen.md), and fails when a run fails. One run is a **case**. When a case fails, the property makes it smaller and reports the smallest failing case it found, with a token that replays it. A property is written inside an ordinary `test` block (§4.7), and `cheby test` gives it its seed, its number of cases and its entries of the failure file ([§13.6](../spec/13-tooling.md#136-tests)).

```cheby
pub exposed type Machine<M, C, R> {
  start: M,
  command: fn(M) -> gen::Generator<C>,
  expect: fn(M, C) -> (M, R),
}
```

- **Properties and cases.** [`check`](#check), [`try_check`](#try_check), [`for_all`](#for_all) and [`try_for_all`](#try_for_all) each run one property. A property runs 100 cases unless `cheby test --cases N` or [`with_cases`](#with_cases) says otherwise (D-1809). A test may run several properties, one after another, and they are numbered from 1 in the order they start (D-1807, D-1813).
- **Failing.** A case fails when its body panics, which a failed `assert` does, when a `try_` body returns `Err`, when the case deadlocks, when it does not finish, when one of its detached fibers panics, or when it calls `process::exit` (D-1811, D-1838, D-1839, D-1841). A property with a failing case panics with [the report](#the-report), so its test fails.
- **The same cases on every run.** A run of `cheby test` has one seed, 0 unless `--seed` sets it, and a property's cases follow from that seed, the test's full name and the property's number. So a property that fails keeps failing in the same way until the code changes, and one that passes keeps passing (D-1807). `cheby test --seed random` explores other cases.
- **Shrinking.** A case is a record of the choices its generators made, and shrinking edits that record and runs the case again, for at most 2,000 runs (D-1803, D-1805). Nothing is written for it, and a value built through a function is built through it again after every step.
- **Skipped cases.** [`assume`](#assume) and `gen::filter` skip a case, and so does a draw that makes too many choices. A property that skips ten times as many cases as it must run gives up and fails (D-1805, D-1812).
- **A case is a closed, controlled world.** The fibers of a case act one at a time, in an order that the case records with its draws. Time in a case is virtual, its network is simulated, and a handle from outside the case cannot be used in it. So a case runs the same way every time, also when its code spawns fibers, sleeps or talks to itself over sockets. [The world of a case](#the-world-of-a-case) has the rules (D-1832, [ADR-0083](../adr/0083-a-case-is-a-closed-controlled-world.md)).
- **Hosts.** Under `cheby run`, in the REPL and in an executable a property runs with seed 0 and 100 cases, uses no failure file and drops no output, and a failing property is a panic whose message is the report. Its place is the call of `check`, `try_check`, `for_all` or `try_for_all`. When a scope caught the panic, the first line of `fiber::show`, `panicked at <path>:<line>:<column>:`, gives that place (D-1965, D-2005). JS hosts follow that rule too, until the plan settles how tests run there (D-1813, D-1846). The standard library's own tests run under `cargo xtask test-std`, which gives each test its seed and full name but no failure file, and keeps all output (D-1983).
- **Numbers.** A property's number and the check that no other property is running belong to the group of the test's fibers, so they hold under every host: per test, and per program under `cheby run` and in an executable. From wave 2 a case's group counts as its test's. In the REPL each entry counts its properties from 1, so an input typed again runs the same cases (D-1964, D-1996).
- **Panics.** Besides a failing property, these are panics: [`draw`](#draw), [`assume`](#assume), [`label`](#label), [`run_sequential`](#run_sequential) and [`run_parallel`](#run_parallel) outside a case, with the message `` `property::<name>` called outside a case ``; `draw` while a generator draws, such as in a function given to `gen::map`, with `` `property::draw` called inside a generator ``; and a property that starts while another property of the same test is running, on any fiber, with `a property was started while another was running` (D-1813, D-1849, D-1964, D-1966). The panics of `check`, `try_check`, `for_all`, `try_for_all`, `draw`, `assume` and `label` are located at their call, as a failing property's is (D-1965, D-2024). Those of `run_sequential` and `run_parallel` have an unknown location (D-732, D-1989). A case that a body skips ends with a panic as well, which a scope in the body may see: `` `property::assume` skipped the case ``, or `` a draw of `property::draw` was rejected, so the case is skipped `` (D-1969). Both are located at the call of `assume` or `draw` (D-1989, D-2027).
- **Constants.** Every function of this module is E0077 in a constant, since each reads the fiber's context or the test's session. No constant can hold a `Machine`, which holds functions (E0068, D-1977).
- **Not promised.** Which cases a seed gives, what a shrink ends at, the limits above and the encoding of a token may change in any release. [What the compatibility promise covers](#what-the-compatibility-promise-covers) lists both sides (D-1808).
- **Written in Cheby.** The module is Cheby over `std::gen`, `std::random`, `std::fiber` and `std::context`, and over private kernels for the session record of a test and for the object of a case (D-1830, D-1832).
- **Status.** The module is in tier 4, and its first wave ships on native. Wave 1 brings everything on this page except the world of a case: [`with_timer_races`](#with_timer_races), [`with_network_faults`](#with_network_faults) and the [machines](#machines) are not in it, so naming one is E0042 until its wave (D-1847). Wave 1 does give each case its seeded stream and hash seed and its own capture (D-1961, D-1962). Wave 2 brings controlled cases, wave 3 machines and wave 4 the simulated network (D-1846, D-1847).
  - Until wave 2, a case that spawns a fiber panics with `a case spawned a fiber, and controlled cases are not built yet`, one that arms a timer, such as with `time::sleep` or `fiber::timeout`, with `a case armed a timer, and controlled cases are not built yet`, and one that opens a socket with `a case opened a socket, and controlled cases are not built yet`. The case fails and is shrunk and reported as any failing case (D-1969). A scope in the body that catches one of these panics does not save the case: it fails with that panic all the same, whatever the body does after (D-1997). `process::run` and `process::output` start their child before they panic, so the child starts and is killed again in every run of the case ([`std::process`](process.md#inside-a-case-of-a-property)).
  - These panics have an unknown location, and with `CHEBY_BACKTRACE=1` their backtrace has no frames of Cheby code, as for a panic raised in the runtime's own code ([§11.6](../spec/11-errors-and-panics.md#116-panic-and-todo), D-2007).
  - Wave 1 leaves these uncontrolled, so inside a case they behave as in a plain test: a handle made outside the case, a wait that never ends, which fails the test as a deadlock without shrinking, the real clock, `process::exit`, which ends the test without shrinking, and `process::with_child`. Each can make a property report `property is not deterministic`, or fail its test outside the property (D-1970).
  - Wave 1 reads no choice of a case's world. So it follows a `native` entry of the failure file that holds one, written by hand or by a later toolchain, strictly and cannot follow it: the entry is stale under `native`, and so is an entry without a target word that holds one. A `js` entry is left alone. A [`with_replay`](#with_replay) token that holds a world choice fails with `property could not replay its token` (D-1963, D-1992).

A property costs its cases: the draws and the body, times the number of cases, plus up to 2,000 more runs when a case fails. The costs are informative.

## Running a property

### `check`

```cheby
pub fn check(body: fn() -> Nil)
```

Runs a property whose cases call `body`. It is written with `use` (§5.10), so the rest of the test's block is the body. The body gets its values from [`draw`](#draw). A case fails when `body` panics. `check` returns when every case passed.

- **Panics:** with [the report](#the-report) when a case fails, when the property gives up, or when a failing case does not fail again (D-1806). It also panics when another property of the test is running.

```cheby
test "an index within the list reads Some" {
  use <- property::check()
  let xs = property::draw(gen::non_empty_list(gen::int()))
  let i = property::draw(gen::int_between(0, list::length(xs) - 1))
  assert list::get(xs, i) != None
}

test "a failing case fails the property, and is reported shrunk" {
  let outcome = {
    use _ <- fiber::scope()
    use <- property::check()
    let n = property::draw(gen::int_between(0, 100))
    assert n < 50
  }
  let assert Err(failure) = outcome
  assert string::starts_with(fiber::message(failure), "property failed after ")
  assert string::contains(fiber::message(failure), ": 50\n")
}
```

### `try_check`

```cheby
pub fn try_check<E>(body: fn() -> Result<Nil, E>)
```

As [`check`](#check), for a body that returns a `Result`, so that `use x <- result::try(…)` works in it as it does in a `test` block (§4.7). A case also fails when `body` returns `Err`. The report shows the result as debug text, such as `Err("boom")`, whatever `E` is (D-1811).

- Like `check` it returns `Nil`, and it does not return the `Err`: a failing case is a panic with the report. That is what its `try_` means here (D-1050).

```cheby
test "an Err fails a try_ property" {
  let outcome = {
    use _ <- fiber::scope()
    use <- property::try_check()
    let n = property::draw(gen::int_between(0, 9))
    case n < 5 {
      True => Ok(Nil)
      False => Err("large")
    }
  }
  let assert Err(failure) = outcome
  assert string::contains(fiber::message(failure), "Err(\"large\")")
}
```

### `for_all`

```cheby
pub fn for_all<T>(generator: gen::Generator<T>, body: fn(T) -> Nil)
```

Runs a property whose cases draw one value from `generator` and call `body` with it. `for_all(g, body)` is `check(fn() { body(draw(g)) })`, and the body may still call [`draw`](#draw) for more values (D-1802). The report names the drawn value by the place of `for_all`.

```cheby
test "reverse twice is the identity" {
  use xs <- property::for_all(gen::list(gen::int()))
  assert list::reverse(list::reverse(xs)) == xs
}
```

### `try_for_all`

```cheby
pub fn try_for_all<T, E>(generator: gen::Generator<T>, body: fn(T) -> Result<Nil, E>)
```

As [`for_all`](#for_all), for a body that returns a `Result`, with the rules of [`try_check`](#try_check).

```cheby
test "parse reads back what show wrote" {
  use n <- property::try_for_all(gen::int())
  use back <- result::try(int::parse(int::show(n)))
  assert back == n
  Ok(Nil)
}
```

## Inside a case

### `draw`

```cheby
pub fn draw<T>(generator: gen::Generator<T>) -> T
```

Draws a value from `generator` for the running case and returns it. A later draw may use an earlier value, which a generator can do only with `gen::then`. It works on every fiber of the case (D-1832). The report shows each draw of the failing case with the place where `draw` is written (D-1826).

- **Panics:** outside a case, and inside a generator, such as in a function given to `gen::map`, `gen::then` or `gen::filter`, where `gen::then` draws the second value instead (D-1966). When the draw is rejected (see [`std::gen`](gen.md)), the case ends as skipped, as [`assume`](#assume) ends it, with the panic `` a draw of `property::draw` was rejected, so the case is skipped `` (D-1969).

```cheby
test "draw outside a case panics" {
  let outcome = fiber::scope(fn(_) { property::draw(gen::int()) })
  let assert Err(failure) = outcome
  assert fiber::message(failure) == "`property::draw` called outside a case"
}
```

### `assume`

```cheby
pub fn assume(condition: Bool)
```

Ends the running case as skipped when `condition` is `False`, and does nothing when it is `True`. A skipped case neither passes nor fails. It states what a body needs of its values when no generator gives only such values.

- `assume(False)` marks the case as skipped and then panics with `` `property::assume` skipped the case ``, located at the call, and the runner reads the mark first (D-2027). A `fiber::scope` in the body that catches that panic sees an ordinary `Panic`, and the case still counts as skipped (D-1812, D-1969).
- **Panics:** outside a case, located at the call (D-2024).

```cheby
test "assume skips the cases that do not fit" {
  use (a, b) <- property::for_all(gen::pair(gen::int_between(-99, 99), gen::int_between(-9, 9)))
  property::assume(b != 0)
  assert a * b / b == a
}

test "a property that skips every case gives up" {
  let outcome = {
    use _ <- fiber::scope()
    use <- property::check()
    property::assume(False)
  }
  let assert Err(failure) = outcome
  assert string::starts_with(fiber::message(failure), "property gave up: ")
}
```

### `label`

```cheby
pub fn label(text: String)
```

Counts the running case under `text`. When a property that labelled a case ends, it writes a table of the labels to standard output: one line of two spaces, the share of the cases that ran in whole percent, rounded down, `% ` and the text, sorted by the share shown, largest first, and then by text (D-2001). Only generated cases are counted: skipped ones, the entries of the failure file, the runs of shrinking and the reruns of a failing case are not. Under [`with_replay`](#with_replay) the table counts the token's one case. A case may carry several labels (D-1991). The table of the test's first property has no heading, and the table of each later property starts with the line `property <number>:`, because when the first property ends nothing knows whether another will start (D-1817, D-1967). A property none of whose counted cases carried a label writes no table and no heading, such as one that fails on its first entry of the failure file or whose labelled cases were all skipped (D-2001).

- The table shows whether the generators reach the cases that matter. With the fixed seed it is the same on every run.
- **Panics:** outside a case, located at the call (D-2024).

```cheby
test "sort keeps the length" {
  use xs <- property::for_all(gen::list(gen::int()))
  property::label(case list::length(xs) {
    0 => "empty"
    1 => "one"
    _ => "longer"
  })
  assert list::length(list::sort(xs)) == list::length(xs)
}
```

Under `cheby test` this test prints its table above its line, for example:

```
  71% longer
  18% empty
  11% one
test my_app "sort keeps the length" ... ok
```

## Settings

A setting is a function that takes a body last and is written with `use`. It applies to the properties that start inside its body, and settings nest and combine (D-1810).

### `with_cases`

```cheby
pub fn with_cases<R>(count: Int, body: fn() -> R) -> R
```

Runs `body`, and the properties that start inside it run `count` cases each, whatever `cheby test --cases` says. A `count` below 1 counts as 1. Entries of the failure file run besides these (D-1809).

```cheby
test "with_cases sets the number of cases" {
  use <- property::with_cases(1000)
  use (a, b) <- property::for_all(gen::pair(gen::int_between(0, 999), gen::int_between(0, 999)))
  assert a + b == b + a
}
```

### `with_replay`

```cheby
pub fn with_replay<R>(token: String, body: fn() -> R) -> R
```

Runs `body`, and the properties that start inside it run the one case that `token` holds, instead of their own cases. A token is the text after `replay:` in a report. It reproduces a failure in one run, under every host, and is meant to be removed again once the bug is found (D-1827).

- The case runs once, with its output dropped under `cheby test`. When it passes, the property returns. When it fails, it runs once more, with its output kept under `cheby test`, and the property fails with [the report](#the-report), whose first line is `property failed on its replay token`. Nothing is shrunk, so the report shows the token's own case (D-1968). The token is in the code already, so `cheby test` adds no entry for it to the failure file (D-2004).
- White space at both ends of `token` is trimmed, as `string::trim` trims it, before the token is decoded, so a token copied with its line end replays (D-2000). The last line of the report then shows the trimmed token (D-2010).
- A token that does not decode, or that the property's generators cannot follow exactly, fails the property with the first line `property could not replay its token`. A choice above its bound, too few choices or choices left over all count as not followed (D-1963), and so does a case that is skipped (D-1994).
- A token is valid for one toolchain version and unchanged generators, and one that holds choices of a schedule is valid on the target that wrote it (D-1808, D-1835).

```cheby
test "a token that is no token fails the property" {
  let outcome = {
    use _ <- fiber::scope()
    use <- property::with_replay("not a token")
    use n <- property::for_all(gen::int())
    assert n == n
  }
  let assert Err(failure) = outcome
  assert string::starts_with(fiber::message(failure), "property could not replay its token")
}
```

### `with_timer_races`

```cheby
pub fn with_timer_races<R>(body: fn() -> R) -> R
```

Runs `body`, and in the cases of the properties that start inside it a timer may fire while fibers can still act: firing the earliest timer is one of the candidates at every decision point. Without it a timer fires only when no fiber of the case can act (D-1836). Use it to test what happens when a timeout wins against work that is still going on.

- Code with timeouts that are only safety nets, such as the read limits of `http::serve`, fails under it by design.

### `with_network_faults`

```cheby
pub fn with_network_faults<R>(body: fn() -> R) -> R
```

Runs `body`, and in the cases of the properties that start inside it the simulated network also draws faults: a `net::connect` may be refused, a connection may be reset, and data may arrive late by a drawn span of the case's clock (D-1843). Without it the network draws only what is legal on every connection.

## The report

A property that fails panics with a panic of its own kind, whose message is the report. Under `cheby test` the report alone is the test's failure block. Under the other hosts it is printed as any panic is, at the place of the property's call (D-1825, D-1965). A scope that catches the panic and raises it again with `fiber::raise` makes it an ordinary panic, so a failure block then starts with the `panicked at` line of the raise (D-1985).

For example, the first test of [`check`](#check) with a bug, an index drawn with `gen::int_between(0, list::length(xs))`, which can be one past the end, fails with this report when it is in `src/main.cheby` of a package `my_app`:

```
---- my_app "an index within the list reads Some" ----
property failed after 10 cases, shrunk in 24 runs
  draw at src/main.cheby:12:12: [0]
  draw at src/main.cheby:13:11: 1
panicked at src/main.cheby:14:10:
assertion failed: list::get(xs, i) != None
  left: None
 right: None
seed: 0  replay: AQAG77C__a7K5Ar0irHb0pqACgAAAAEA
```

The parts, in order:

1. **The first line.** `property failed after N cases, shrunk in M runs` for a generated case, where N counts the cases that ran up to and including the failing one, skipped ones left out, and M every run of the shrinker, rejected candidates included (D-1985). A count of one takes the singular, as in `property failed after 1 case, shrunk in 1 run`, and every other count the plural, `0 runs` included (D-2025, D-2026). `property failed on a case of cheby.failures, shrunk in M runs` for an entry of the failure file. `property failed on its replay token` for the case of a token, which is not shrunk (D-1968). `property gave up: S cases skipped, R ran`, which ends the report. `property is not deterministic`, when the failing case did not fail again from the same record (D-1806). `property could not replay its token`, which ends the report.
2. **The draws.** One line `  draw at <path>:<line>:<column>: <value>` for each draw of the case, in the order drawn, with the value as debug text. The place is where `draw`, `for_all` or `try_for_all` is written (D-1826).
3. **The world.** One line for each choice of the case's world that was not its first option: a switch to another fiber, a timer that fired, a short read, a fault. Each names what happened and the place of the operation. A case with one fiber and no network has none. The text of these lines is informative.
4. **What ended the case.** The panic report of the failing fiber, as `fiber::show` gives it. Or the debug text of the `Err` that a `try_` body returned. Or `all fibers are blocked` and one line `  blocked in <operation> at <location>` per blocked fiber, as in [§10.4](../spec/10-concurrency.md#104-detached-fibers). Or `case did not finish in 100000 decisions`. Or `process::exit called with status n`. In a report of `property is not deterministic`, this is the ending of the rerun when the rerun ended with a panic of its body or an `Err`, and otherwise, when it passed, read past its record or above a bound, or was skipped, the ending of the earlier failing run (D-1998).
5. **The last line.** `seed: <seed>  replay: <token>`, with the seed of the run, so that `cheby test --seed <seed>` with a filter runs the property again, and the token of the shrunk case for [`with_replay`](#with_replay).
6. **The backtrace.** Under `cheby test` with `CHEBY_BACKTRACE=1`, when the reported run ended with a panic, the block ends with that panic's backtrace, as [§11.6](../spec/11-errors-and-panics.md#116-panic-and-todo) gives it (D-1979). It holds the frames of the property's body and of what the body called, and none of the frames of `std::property`, `std::random` and `std::fiber` that run the case (D-1999). The cut falls at the frame of the case's scope, and inward of it those modules' frames go up to the first frame of other code, so frames of them that the body called stay, and a panic in a function given to a generator while `for_all` draws keeps that function's frames and those of `std::gen` (D-2009). When only those modules' frames are inward of the case's scope, the innermost stays unless it is one of `std::property`, such as `in std::fiber::raise`, and when it is one of `std::property`, because tail calls replaced the body's frames, as when the body ends in `result::expect`, the backtrace is `backtrace:` and the line `  <no frames: tail calls replaced the body's frames>`. A walk that stops inside the body is kept whole, with its `(N more frames)` line (D-2020). The cut works the same under `--release`, where a copied closure keeps the name of its function (D-2019). The other hosts print the same backtrace after the report, and none of the property's own panic (D-1990). A report of `property is not deterministic` has one only when its rerun ended with a panic of its body (D-1998).

Every number in a report is a count, so the report is the same on every run and on every machine (D-1805).

## The world of a case

A case is a function of its record: the same choices give the same run. The rules of this section make that true for code that spawns fibers, waits, reads clocks and uses the network (D-1832). They apply inside a case only. Code outside a property, also in the same test, runs as it always does.

### Schedules

The fibers of a case act one at a time. A fiber is switched out only at a **decision point**, and there a choice of the case picks which fiber acts next (D-1833, D-1834). The other tests of the run still go on in parallel.

| Decision points                                                                                    | Native | JS     |
| -------------------------------------------------------------------------------------------------- | ------ | ------ |
| the acting fiber waits or ends                                                                     | yes    | yes    |
| `channel::send`, `channel::receive`, `selector::select`, and the other waits of `std::channel`     | yes    | yes    |
| `fiber::join`, `fiber::yield_now`, the close of a `scope` or a `timeout`                           | yes    | yes    |
| `time::sleep`, `time::sleep_until`                                                                 | yes    | yes    |
| the operations of `std::net`, `std::file` and the file functions of `std::io`, and `io::read_line` | yes    | yes    |
| the waits on the exit and the pipes of a child of `std::process`                                   | yes    | yes    |
| starting a child of `std::process`                                                                 | yes    | OQ-P14 |
| `fiber::spawn`, `spawn_with_stack`, `spawn_detached`, `fiber::cancel`                              | yes    | no     |
| `channel::send_now`, `channel::receive_now`, `selector::select_now`                                | yes    | no     |
| a write to standard output or standard error                                                       | yes    | no     |
| a reading of the clock                                                                             | yes    | no     |

- On JS a decision point is a real suspension point ([§12.3](../spec/12-targets-and-ffi.md#123-javascript)), since nothing can switch a fiber between two of them there. So a recorded schedule belongs to the target that wrote it (D-1835). Whether starting a child of `std::process` suspends on JS, and so is one, waits for OQ-P14 (D-1971).
- The yield checks at function entries switch nothing inside a case. A handle that its last release closes is no decision point, and neither is making a handle.
- The candidates at a decision point are the fibers that can act, in the order the case spawned them, with the fiber that acted last first. So the first option is to let the same fiber go on, and a shrunk schedule has the fewest switches.
- Which ready arm a `selector::select` takes is a choice of the case as well.
- A case that passes 100,000 decision points fails as one that did not finish. Code that reaches no decision point at all, such as a loop that only computes, cannot be stopped inside a case, not by `fiber::timeout` either, and hangs its test (D-1837).

### Time

A case has its own clock and timers (D-1836).

- The clock starts at 2000-01-01T00:00:00Z, and its monotonic reading at `instant::from_origin(duration::zero)`. It moves only when a timer fires, to that timer's deadline. So a `time::sleep` of an hour returns at once, an hour later.
- A timer fires only when no fiber of the case can act. Then the earliest fires, and timers with the same deadline fire in the order they were armed. [`with_timer_races`](#with_timer_races) lets a timer fire earlier.
- `time::now`, `time::monotonic`, `time::elapsed` and `time::sleep_until` read the case's clock, and so do `time::now_on` and `time::monotonic_on` when given `time::system_clock()`. A clock that the code provides in context, in the body or around the property, still wins for the functions that read the context. Timers always follow the case's clock.
- A loop that waits by reading the clock never sees it move. It passes decision points, so it ends as a case that did not finish.

```cheby
test "a sleep inside a case costs no time and moves the clock" {
  use <- property::with_cases(3)
  use <- property::check()
  let start = time::monotonic()
  time::sleep(duration::hours(1))
  assert time::elapsed(start) == duration::hours(1)
}
```

### Deadlocks

A case is deadlocked when the acting fiber must wait, no fiber of the case can act and no timer of the case is pending. A fiber that waits on a child process waits on the outside world, so a case in which one does is not deadlocked (D-1971). A deadlock is a failure of the case, found at once: the case's fibers are cancelled and unwind, and the property shrinks the case and reports the blocked fibers (D-1838). User code still cannot catch a deadlock ([§10.4](../spec/10-concurrency.md#104-detached-fibers)). Under `cheby run` such a property ends as a panic, with status 101.

```cheby
test "a deadlock in a case fails the property" {
  let outcome = {
    use _ <- fiber::scope()
    use <- property::check()
    let (tx, rx) = channel::new::<Int>(0)
    let assert Ok(n) = channel::receive(rx)
    let _ = channel::send(tx, n)
  }
  let assert Err(failure) = outcome
  assert string::contains(fiber::message(failure), "all fibers are blocked")
  assert string::contains(fiber::message(failure), "blocked in channel::receive at ")
}
```

### Fibers, handles and output

- **Detached fibers.** A fiber that a case spawns detached ends with the case: it is cancelled and unwinds when the body has returned, and the drop functions of user external types run. A panic in a detached fiber of a case fails the case, where outside a case it is only printed (D-1839).
- **Handles stay inside.** An operation inside a case on a `Sender`, `Receiver`, `Selector`, `Fiber`, `Scope`, `File`, `Listener`, `Connection`, `process::Child`, `process::Reader` or `process::Writer` that was made outside the case panics with `a <kind> from outside the case was used inside it`. The standard streams, `context::Context` values and values of user external types may cross. So a pool or a server that a test starts before its property cannot serve the property: each case starts its own. A logger that sends to a channel made outside panics too, so `log::capture` goes inside the body (D-1840).
- **Output.** Under `cheby test`, each case writes into a capture of its own, and what it writes to standard output and standard error is shown only for the run that the report shows, which is the confirming run. A passing property shows nothing of its cases. Label tables are not dropped. A fiber of the test outside the case writes to the test's capture as usual. A host that captures no output shows what every run writes (D-1816, D-1962).
- **Randomness and hashing.** Each case runs under a seeded stream and a hash seed of its own, the first two choices of its record, which shrinking never changes. So the host functions of `std::random` and the iteration order of a `Map` or a `Set` made in the case are the same when the case runs again, and differ from case to case. This holds from wave 1 (D-1814, D-1815, D-1961).
- **Child processes.** A case may start a child with `std::process`. The start and the waits on the child are decision points, a wait on a child never counts as a deadlock, and the case's children are killed and reaped when it ends, with their inherited output in the case's capture. Which child is ready first is the system's choice, so such a case may fail as not deterministic (D-1971).
- **Files and exits.** File operations, reads of standard input and `@blocking` foreign calls run inside their fiber's turn. `file::with_temp_dir` makes its directory under a parent that is removed when the case ends. A property that reads standard input may fail as not deterministic. `process::exit(n)` fails the case, and no signal reaches a `process::until_interrupted` scope that a case opened (D-1841).

### The network

Inside a case `std::net` works on listeners and connections in memory (D-1842, D-1843).

- The network of a case is closed: `net::connect` reaches only a listener of the same case, and fails with an error for which `io::is_connection_refused` holds when there is none.
- A host is only a name, and no name is looked up. A listener on `0.0.0.0` or `::` accepts every name, and `localhost`, `127.0.0.1` and `::1` are one host. Port 0 takes the ports from 49152 upward, in order.
- A `net::read_bytes` may return fewer bytes than are there, though at least one, and the data of one `net::write_bytes` may arrive in pieces. A write waits while 64 KiB of its connection's data sit unread. A correct program handles all of this on a real network too.
- [`with_network_faults`](#with_network_faults) adds refused connects, resets and delays.
- An `https` request inside a case fails with an error for which `http::is_tls` holds, since nothing in a case speaks TLS. On JS, `http::send` and `http::serve` panic inside a case for now.

```cheby
test "a connect inside a case reaches only the listeners of the case" {
  use <- property::with_cases(1)
  use <- property::check()
  let assert Err(reason) = net::connect("example.com", 80)
  assert io::is_connection_refused(reason)
}
```

## Machines

A **machine** describes a model of a system that has an identity, such as a service behind a channel, a file or a connection: the model's first state, how to draw the next command in a state, and what the model expects of a command (D-1844). `Machine<M, C, R>` has the model's state `M`, the command `C` and a command's result `R`. No constant can hold a machine, because it holds functions. A model test of a plain value, such as a collection, needs no machine: draw a list of operations and fold it over the value and the model.

### `run_sequential`

```cheby
pub fn run_sequential<M, C, R>(machine: Machine<M, C, R>, perform: fn(C) -> R)
```

Inside a case, draws commands one after another, each from `machine.command` of the model's current state, runs each against the real system with `perform`, and compares its result by `==` with the result that `machine.expect` gives. The first difference fails the case, with the commands so far and both results. The number of commands is drawn like the length of a list, and shrinking removes whole commands. Each run draws its commands from the model again, so a machine needs no preconditions.

- **Panics:** outside a case. `==` panics when a result holds a function or a handle (§3.13).

### `run_parallel`

```cheby
pub fn run_parallel<M, C, R>(machine: Machine<M, C, R>, fibers: Int, perform: fn(C) -> R)
```

Inside a case, draws and runs a prefix of commands as [`run_sequential`](#run_sequential) does, then draws one list of commands for each of `fibers` fibers from the model's state after the prefix, at most 8 commands in all, and runs the lists on that many spawned fibers at once. A `fibers` below 2 counts as 2. The case passes when some order of those commands gives the observed results from the model, where the order keeps each fiber's own order and never puts a command before one that had returned before it started (D-1845). So it checks that the system is linearizable. The schedule of the fibers is part of the case, so a race found this way replays and shrinks.

- **Panics:** outside a case.

```cheby
test "a buffered channel is a queue, for one fiber and for two" {
  fn queue() -> property::Machine<List<Int>, Option<Int>, Option<Int>> {
    property::Machine {
      start: [],
      command: fn(_) { gen::option(gen::int()) },
      expect: fn(waiting, command) {
        case command, waiting {
          Some(n), _ => (list::append(waiting, [n]), None)
          None, [first, ..rest] => (rest, Some(first))
          None, [] => ([], None)
        }
      },
    }
  }
  fn perform(
    tx: channel::Sender<Int>,
    rx: channel::Receiver<Int>,
    command: Option<Int>,
  ) -> Option<Int> {
    case command {
      Some(n) => {
        let _ = channel::send_now(tx, n)
        None
      }
      None => case channel::receive_now(rx) {
        Some(Ok(n)) => Some(n)
        _ => None
      }
    }
  }
  property::check(fn() {
    let (tx, rx) = channel::new::<Int>(128)
    property::run_sequential(queue(), fn(command) { perform(tx, rx, command) })
  })
  property::check(fn() {
    let (tx, rx) = channel::new::<Int>(128)
    property::run_parallel(queue(), 2, fn(command) { perform(tx, rx, command) })
  })
}
```

Here a command `Some(n)` sends `n` and `None` takes the oldest waiting value. The channel holds 128 values, more than a case ever sends.

## What the compatibility promise covers

From 1.0 on, the promise of [§1.6](../spec/01-overview.md#16-stability-and-licensing) covers the functions and types of this module and of `std::gen`, the syntax of the failure file ([§13.6](../spec/13-tooling.md#136-tests)), the start of a case's clock and the port numbers of a case's network. It does not cover which cases a seed gives, how values are distributed, what a shrink ends at, the limits (2,000 runs, 10,000 choices, a nesting of 500, 100,000 decision points, ten skips per case), the strategy that draws a schedule, the encoding of a token, or the text of the world's lines in a report. So a seed, a token and an entry of the failure file are valid for one toolchain version (D-1808).
