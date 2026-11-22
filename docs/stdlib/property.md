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
- **Hosts.** Under `cheby run`, in the REPL, in an executable and in the standard library's own tests a property runs with seed 0 and 100 cases, uses no failure file and drops no output, and a failing property is a panic whose message is the report. JS hosts follow that rule too, until the plan settles how tests run there (D-1813, D-1846).
- **Panics.** Besides a failing property, these are panics: [`draw`](#draw), [`assume`](#assume), [`label`](#label), [`run_sequential`](#run_sequential) and [`run_parallel`](#run_parallel) outside a case, with the message `` `property::<name>` called outside a case ``, and a property that starts while another property of the same test is running, with `a property was started while another was running` (D-1813, D-1849).
- **Not promised.** Which cases a seed gives, what a shrink ends at, the limits above and the encoding of a token may change in any release. [What the compatibility promise covers](#what-the-compatibility-promise-covers) lists both sides (D-1808).
- **Written in Cheby.** The module is Cheby over `std::gen`, `std::random`, `std::fiber` and `std::context`, and over private kernels for the session record of a test and for the object of a case (D-1830, D-1832).
- **Status.** The module is in tier 4 and is planned: importing it is E0038 until its first wave ships. Wave 1 brings everything on this page except the world of a case, wave 2 controlled cases, wave 3 [machines](#machines) and wave 4 the simulated network. Until wave 2, a case that spawns a fiber, arms a timer or opens a socket panics and says that controlled cases are not built yet (D-1846, D-1847).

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

- **Panics:** outside a case. When the draw is rejected (see [`std::gen`](gen.md)), the case ends as skipped, as [`assume`](#assume) ends it.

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

- `assume(False)` marks the case as skipped and then panics, and the runner reads the mark first. A `fiber::scope` in the body that catches that panic sees an ordinary `Panic`, and the case still counts as skipped (D-1812).
- **Panics:** outside a case.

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

Counts the running case under `text`. When a property that labelled a case ends, it writes a table of the labels to standard output: one line of two spaces, the share of the cases that ran in whole percent, rounded down, `% ` and the text, sorted by falling share and then by text. Skipped cases are not counted, and a case may carry several labels. When the test runs more than one property, the line `property <number>:` comes first (D-1817).

- The table shows whether the generators reach the cases that matter. With the fixed seed it is the same on every run.
- **Panics:** outside a case.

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

- A token that does not decode, or that the property's generators cannot follow, fails the property with the first line `property could not replay its token`.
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

A property that fails panics with a panic of its own kind, whose message is the report. Under `cheby test` the report alone is the test's failure block. Under the other hosts it is printed as any panic is (D-1825).

```
---- my_app "an index within the list reads Some" ----
property failed after 17 cases, shrunk in 42 runs
  draw at src/main.cheby:12:12: [0]
  draw at src/main.cheby:13:11: 1
panicked at src/main.cheby:14:10:
assertion failed: list::get(xs, i) != None
  left: None
 right: None
seed: 0  replay: AQEAAQ
```

The parts, in order:

1. **The first line.** `property failed after N cases, shrunk in M runs` for a generated case, where N counts the cases up to the first failing one. `property failed on a case of cheby.failures, shrunk in M runs` for an entry of the failure file. `property gave up: S cases skipped, R ran`, which ends the report. `property is not deterministic`, when the failing case did not fail again from the same record (D-1806). `property could not replay its token`, which ends the report.
2. **The draws.** One line `  draw at <path>:<line>:<column>: <value>` for each draw of the case, in the order drawn, with the value as debug text. The place is where `draw`, `for_all` or `try_for_all` is written (D-1826).
3. **The world.** One line for each choice of the case's world that was not its first option: a switch to another fiber, a timer that fired, a short read, a fault. Each names what happened and the place of the operation. A case with one fiber and no network has none. The text of these lines is informative.
4. **What ended the case.** The panic report of the failing fiber, as `fiber::show` gives it. Or the debug text of the `Err` that a `try_` body returned. Or `all fibers are blocked` and one line `  blocked in <operation> at <location>` per blocked fiber, as in [§10.4](../spec/10-concurrency.md#104-detached-fibers). Or `case did not finish in 100000 decisions`. Or `process::exit called with status n`.
5. **The last line.** `seed: <seed>  replay: <token>`, with the seed of the run, so that `cheby test --seed <seed>` with a filter runs the property again, and the token of the shrunk case for [`with_replay`](#with_replay).

Every number in a report is a count, so the report is the same on every run and on every machine (D-1805).

## The world of a case

A case is a function of its record: the same choices give the same run. The rules of this section make that true for code that spawns fibers, waits, reads clocks and uses the network (D-1832). They apply inside a case only. Code outside a property, also in the same test, runs as it always does.

### Schedules

The fibers of a case act one at a time. A fiber is switched out only at a **decision point**, and there a choice of the case picks which fiber acts next (D-1833, D-1834). The other tests of the run still go on in parallel.

| Decision points                                                                                     | Native | JS  |
| --------------------------------------------------------------------------------------------------- | ------ | --- |
| the acting fiber waits or ends                                                                      | yes    | yes |
| `channel::send`, `channel::receive`, `selector::select`, and the other waits of `std::channel`      | yes    | yes |
| `fiber::join`, `fiber::yield_now`, the close of a `scope` or a `timeout`                            | yes    | yes |
| `time::sleep`, `time::sleep_until`                                                                  | yes    | yes |
| the operations of `std::net`, `std::file` and the file functions of `std::io`, and `io::read_line`  | yes    | yes |
| `fiber::spawn`, `spawn_with_stack`, `spawn_detached`, `fiber::cancel`                               | yes    | no  |
| `channel::send_now`, `channel::receive_now`, `selector::select_now`                                 | yes    | no  |
| a write to standard output or standard error                                                        | yes    | no  |
| a reading of the clock                                                                              | yes    | no  |

- On JS a decision point is a real suspension point ([§12.3](../spec/12-targets-and-ffi.md#123-javascript)), since nothing can switch a fiber between two of them there. So a recorded schedule belongs to the target that wrote it (D-1835).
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

A case is deadlocked when the acting fiber must wait, no fiber of the case can act and no timer of the case is pending. That is a failure of the case, found at once: the case's fibers are cancelled and unwind, and the property shrinks the case and reports the blocked fibers (D-1838). User code still cannot catch a deadlock ([§10.4](../spec/10-concurrency.md#104-detached-fibers)). Under `cheby run` such a property ends as a panic, with status 101.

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
- **Handles stay inside.** An operation inside a case on a `Sender`, `Receiver`, `Selector`, `Fiber`, `Scope`, `File`, `Listener` or `Connection` that was made outside the case panics with `a <kind> from outside the case was used inside it`. The standard streams, `context::Context` values and values of user external types may cross. So a pool or a server that a test starts before its property cannot serve the property: each case starts its own. A logger that sends to a channel made outside panics too, so `log::capture` goes inside the body (D-1840).
- **Output.** Under `cheby test`, what a case writes to standard output and standard error is shown only for the run that the report shows. A passing property shows nothing of its cases. Label tables are not dropped. A host that captures no output shows what every run writes (D-1816).
- **Randomness and hashing.** Each case runs under a seeded stream and a hash seed of its own, both part of its record. So the host functions of `std::random` and the iteration order of a `Map` or a `Set` made in the case are the same when the case runs again, and differ from case to case (D-1814, D-1815).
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
