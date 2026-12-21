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
- **Contracts.** A violated `requires` clause in a case is a panic of its body, so it fails the case. [`assume`](#assume) is the way to skip a case whose values a function does not accept (§11.9, D-2342).
- **The same cases on every run.** A run of `cheby test` has one seed, 0 unless `--seed` sets it, and a property's cases follow from that seed, the test's full name and the property's number. So a property that fails keeps failing in the same way until the code changes, and one that passes keeps passing (D-1807). `cheby test --seed random` explores other cases.
- **Shrinking.** A case is a record of the choices its generators made, and shrinking edits that record and runs the case again, for at most 2,000 runs (D-1803, D-1805). Nothing is written for it, and a value built through a function is built through it again after every step.
- **Skipped cases.** [`assume`](#assume) and `gen::filter` skip a case, and so does a draw that makes too many choices. A property that skips ten times as many cases as it must run gives up and fails (D-1805, D-1812).
- **A case is a closed, controlled world.** The fibers of a case act one at a time, in an order that the case records with its draws. Time in a case is virtual, its network is simulated, and a handle from outside the case cannot be used in it. So a case runs the same way every time, also when its code spawns fibers, sleeps or talks to itself over sockets. [The world of a case](#the-world-of-a-case) has the rules (D-1832, [ADR-0083](../adr/0083-a-case-is-a-closed-controlled-world.md)).
- **Hosts.** Under `cheby run`, in the REPL and in an executable a property runs with seed 0 and 100 cases, uses no failure file and drops no output, and a failing property is a panic whose message is the report. Its place is the call of `check`, `try_check`, `for_all` or `try_for_all`. When a scope caught the panic, the first line of `fiber::show`, `panicked at <path>:<line>:<column>:`, gives that place (D-1965, D-2005). `cheby run --target js`, a JS build that a host runs directly and a browser follow that rule too. Under `cheby test --target js` a property has the session, the flags and the failure file that it has on native, and its entries carry the word `js` (D-1813, D-2262, D-2263). The standard library's own tests run under `cargo xtask test-std`, which gives each test its seed and full name but no failure file, and keeps all output (D-1983).
- **Numbers.** A property's number and the check that no other property is running belong to the group of the test's fibers, so they hold under every host: per test, and per program under `cheby run` and in an executable. A case's group counts as its test's. In the REPL each entry counts its properties from 1, so an input typed again runs the same cases (D-1964, D-1996).
- **Panics.** Besides a failing property, these are panics: [`draw`](#draw), [`assume`](#assume), [`label`](#label), [`run_sequential`](#run_sequential) and [`run_parallel`](#run_parallel) outside a case, with the message `` `property::<name>` called outside a case ``; `draw` while a generator draws, such as in a function given to `gen::map`, with `` `property::draw` called inside a generator ``, and `run_sequential` and `run_parallel` there with their own names (D-2197); and a property that starts while another property of the same test is running, on any fiber, with `a property was started while another was running` (D-1813, D-1849, D-1964, D-1966). The panics of `check`, `try_check`, `for_all`, `try_for_all`, `draw`, `assume`, `label`, `run_sequential` and `run_parallel` are located at their call, as a failing property's is (D-1965, D-2024, D-2197). A case that a body skips ends with a panic as well, which a scope in the body may see: `` `property::assume` skipped the case ``, or `` a draw of `property::draw` was rejected, so the case is skipped `` (D-1969). Both are located at the call of `assume` or `draw` (D-1989, D-2027). A rejected command of `run_sequential` or `run_parallel` skips the case with its own text (D-2197).
- **Constants.** Every function of this module is E0077 in a constant, since each reads the fiber's context or the test's session. No constant can hold a `Machine`, which holds functions (E0068, D-1977).
- **Not promised.** Which cases a seed gives, what a shrink ends at, the limits above and the encoding of a token may change in any release. [What the compatibility promise covers](#what-the-compatibility-promise-covers) lists both sides (D-1808).
- **Written in Cheby.** The module is Cheby over `std::gen`, `std::random`, `std::fiber` and `std::context`, and over private kernels for the session record of a test and for the object of a case (D-1830, D-1832).
- **Status.** The module is in tier 4, and everything on this page ships on native and on JS (D-1846, D-1847, D-2263). It came in four waves. Wave 1 brought the library and the runner, with each case's seeded stream, hash seed and capture (D-1961, D-1962), wave 2 controlled cases, the [world of a case](#the-world-of-a-case) and [`with_timer_races`](#with_timer_races) (D-1832 to D-1841), wave 3 the [machines](#machines): `Machine`, [`run_sequential`](#run_sequential) and [`run_parallel`](#run_parallel) (D-1844, D-1845, D-2196 to D-2204), and wave 4 the [simulated network](#the-network) and [`with_network_faults`](#with_network_faults) (D-1842, D-1843, D-2215 to D-2227).  - On the thread backend, which Windows uses until M6, a case has no network: one that opens a socket, with `net::listen` or `net::connect`, also inside `http::send` and `http::serve`, panics with `a case opened a socket, and controlled cases are not built yet`. The case fails and is shrunk and reported as any failing case, and a scope in the body that catches the panic does not save the case (D-1997, D-2215). The panic has an unknown location, and with `CHEBY_BACKTRACE=1` its backtrace has no frames of Cheby code, as for a panic raised in the runtime's own code ([§11.6](../spec/11-errors-and-panics.md#116-panic-and-todo), D-2007).
  - There a case that spawns a fiber panics in the same way, with `a case spawned a fiber, and controlled cases are not built yet`, and one that arms a timer, such as with `time::sleep` or `fiber::timeout`, with `a case armed a timer, and controlled cases are not built yet` (D-2036, D-2071). There a case reads the real clock, and a wait that never ends stops the run with the runtime's fatal error, as outside a case. A handle from outside the case panics there as on native (D-2072). A function of `std::process` that starts a child, `process::run` and `process::output` included, ends the program there with the runtime's fatal error before it spawns any fiber, as outside a case ([`process.md`](process.md), D-1919). From wave 3, [`run_parallel`](#run_parallel) spawns its fibers, so there it fails its case with the first of these panics until M6, and [`run_sequential`](#run_sequential) works there when `perform` spawns no fiber (D-2202).
  - Every decision counts toward the limit of 100,000, also one with a single candidate, and only the drawn values count toward the 10,000 choices that make a case too large. So the token of a long schedule can reach about 130 KB (D-2037).
  - A `native` entry of the failure file or token that holds world choices is followed. An entry without a target word whose token names another target, such as `js`, is stale (D-2047, D-2073).
  - Whether a `File` opened outside a case may be used inside it is open. Until it is settled, such a use panics, as for every handle from outside (D-1840).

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

Draws a value from `generator` for the running case and returns it. A later draw may use an earlier value, which a generator can do only with `gen::then`. It works on every fiber of the case (D-1832), and no other fiber of the case acts while it draws, unless the drawing fiber must wait (D-2054). The report shows each draw of the failing case with the place where `draw` is written (D-1826).

- **Panics:** outside a case, and inside a generator, such as in a function given to `gen::map`, `gen::then` or `gen::filter`, where `gen::then` draws the second value instead (D-1966). On another fiber of the case while a draw is open, with the same message (D-2054). When the draw is rejected (see [`std::gen`](gen.md)), the case ends as skipped, as [`assume`](#assume) ends it, with the panic `` a draw of `property::draw` was rejected, so the case is skipped `` (D-1969).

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
- A token that does not decode, or that the property's generators cannot follow exactly, fails the property with the first line `property could not replay its token`. A choice above its bound, too few choices or choices left over all count as not followed (D-1963), and so does a case that is skipped (D-1994). A step of a [machine](#machines) past the end of the token's record is no such case: it reads a stop, which ends the machine's commands (D-2206).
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

Runs `body`, and in the cases of the properties that start inside it a timer may fire while fibers can still act: firing the earliest timer is one of the candidates at every decision point, and at the pick of the next fiber when a fiber ends (D-2094). Without it a timer fires only when no fiber of the case can act (D-1836). Use it to test what happens when a timeout wins against work that is still going on.

- Firing is the last candidate, after every fiber, also after the yielding fiber at `fiber::yield_now` (D-2033), so the first option never fires a timer early, and a shrunk case keeps only the early firings it needs. One firing fires every timer at the earliest deadline, in the order they were armed (D-2045).
- Every decision point of a generated case may take the firing, so a body that passes many decision points inside a `fiber::timeout` sees its timer fire early in most generated cases, also on one fiber (D-2046).
- The setting is read when a property starts, and a token does not record it. It is part of the code, as the generators are, so a token written under it may not replay without it (D-2045).
- A loop that polls the clock can see the clock move under it (D-2059).
- Code with timeouts that are only safety nets, such as the limits of `http::serve` on its reads and writes, fails under it by design.

### `with_network_faults`

```cheby
pub fn with_network_faults<R>(body: fn() -> R) -> R
```

Runs `body`, and in the cases of the properties that start inside it the simulated network also draws faults: a `net::connect` may be refused, a connection may be reset, and data may arrive late by a drawn span of the case's clock (D-1843). Without it the network draws only what is legal on every connection.

- A refusal is a choice at a `net::connect` that finds a listener. A connect that finds none is refused anyway (D-1842, D-2220).
- A reset is a choice at the entry of `net::read_bytes` and of `net::write_bytes`, and it is harsh: the operation that draws it fails with an error for which `io::is_connection_reset` holds, the data in flight and unread in both directions is dropped, every later read or non-empty write on either end fails with the reset, and a `close` still succeeds (D-2220). An empty `net::write_bytes` still returns `Ok(Nil)` while its end is not closed, as it sends nothing (D-2230). A reset that a `close` with unread data causes is gentler, with or without faults: the peer first reads the data that had arrived ([The network](#the-network), D-2219).
- A delay is a choice for each delivered piece of a write, among no delay, 1 ms, 10 ms, 100 ms, 1 s, 10 s and 60 s of the case's clock, in that order. Delays keep the order of the data, so a piece never arrives before one written before it, and the end of a stream comes after the delayed data (D-2220). The pieces in flight count toward the 64 KiB of unread data of their direction, so a write that finds no room waits, in the case's time, until a delayed piece arrives, up to 60 s, and a `fiber::timeout` around it can fire (D-2233). A `close` whose unread data resets the peer delivers the pieces in flight toward the peer before the reset, so the peer reads them first, and the pieces in flight toward the closing end count as its unread data, so they reset the peer and are dropped (D-2234). The timer of a delay is a timer of the case whose operation is `net::write_bytes`, so under [`with_timer_races`](#with_timer_races) it can fire early (D-2216).
- Each fault is a choice of the case's world, recorded and not counted toward the limit of decisions, and its first option is no fault, so a shrunk case keeps only the faults that its failure needs (D-2220, D-2224).
- The setting is read when a property starts, and a token does not record it, as for `with_timer_races` (D-2045, D-2220).
- A delay of up to 60 s outlasts timeouts that are shorter, so code with such timeouts, such as `http::serve` with its limits of 30 s and 60 s on reads and of 60 s on writes, sees them fire under it (D-2220, D-2238).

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
2. **The draws.** One line `  draw at <path>:<line>:<column>: <value>` for each draw of the case, in the order drawn, with the value as debug text. The place is where `draw`, `for_all` or `try_for_all` is written (D-1826). A command of a [machine](#machines) is a draw too, and its line is `  command <k> at <place>: <command>`, at the call of `run_sequential` or `run_parallel`, with the commands of one call numbered from 1 in the order drawn. A command of one of `run_parallel`'s lists adds its list after the place, as in `  command 5 at <place>, list 2: None` (D-2196).
3. **The world.** One line for each choice of the case's world that was not its first option, in the order the choices were made: a switch to another fiber, the arm a `select` took, a timer that fired early, and a choice of the [network](#the-network): a short read, a write in pieces or a fault. Each names what happened and the place of the decision point: the call in the code that reached it, also when that call is a tail call to a function of std that calls no function value on the calling fiber, such as `io::println`, `channel::receive` or `fiber::spawn`, or to a reading of the clock, a log function, `log::capture`, `process::run`, `process::output` or a client function of `std::http`, such as `http::get` ([§5.15.3](../spec/05-expressions.md#5153-guaranteed-tail-calls), D-1059, D-2081, D-2083, D-2089, D-2093, D-2235). A case with one fiber that uses no socket has none. The fibers of a case are numbered from 1 in the order the case spawned them, and the body's fiber is fiber 1 (D-2029):
   - `  switch at <place> in <operation>: fiber <n> acts`, where the operation is the one at the decision point, such as `channel::send`. A decision inside a function of std is named by the public function that the code called: `process::run`, `process::output` or `process::with_child` for the start, the input, the output and the end of their child (D-2080), and a log function such as `log::info` for the reading of the clock, the write of its line and the send of its record to the logger of `log::capture` (D-2083, D-2091), and `log::capture` for the end mark it sends and its reads of the records (D-2093). The fibers that `process::run` and `process::output` start for the child's streams are members of the case: their spawn place is the code's call, and every decision of them and of the calling fiber inside the call is named by the function, at that call (D-2085). The spawns and joins of the fibers that [`run_parallel`](#run_parallel) starts, and the close of their scope, are named by `property::run_parallel`, at its call, here and in a deadlock's lines, and the decisions inside `perform` keep their own (D-2198). The first line that names a fiber spawned in the case adds ` (spawned at <place>)`. When the turn passes from a fiber that waits for the lock of a file, pipe, child or socket direction to a fiber that is not the first option, the line has the place and the operation of the waiting fiber's call (D-2074).
   - `  switch at the end of fiber <n>: fiber <m> acts`, when fiber `<n>` ended and the fiber that acts next is not the first option (D-2066).
   - `  switch after the timers at <place>: fiber <m> acts`, when a firing of the case's timers woke several fibers and fiber `<m>` was not the first option. The place is the wait of fiber `<m>` that the firing ended (D-2079).
   - `  select at <place>: arm <k> of <n>`, where `<n>` is the number of the selector's arms and `<k>` the chosen arm's place among them in the order they were added, counted from 1 (D-2067).
   - `  timer of <operation> fired early at <place>`, under [`with_timer_races`](#with_timer_races), where the operation is the one that armed the timer: `time::sleep`, also inside `time::sleep_until`, `fiber::timeout`, `selector::select`, or `net::write_bytes` for the delay of a piece under [`with_network_faults`](#with_network_faults) (D-2216). Where the timer was armed is not written. A firing that fires several timers writes one line for each, in the order they were armed, all with the place of the decision (D-2068). When the firing is chosen where a fiber ends, the place is `the end of fiber <n>` (D-2094), followed by ` (spawned at <place>)` on the first line that names fiber `<n>` (D-2101), and at a wait whose place is not known it is `<unknown location>` (D-2097).
   - `  short read at <place> in net::read_bytes: <k> of <n> bytes`, when a read took `<k>` of the `<n>` bytes it could take, where `<n>` is the least of the bytes that had arrived, the read's limit, taken as 1 when it is lower, and 64 KiB (D-2216, D-2224).
   - `  pieces at <place> in net::write_bytes: <n> bytes in <p> pieces`, when a write of `<n>` bytes was split into `<p>` pieces (D-2216, D-2217).
   - `  refused at <place> in net::connect`, `  reset at <place> in net::<operation>`, where the operation is `read_bytes` or `write_bytes`, and `  delay at <place> in net::write_bytes: piece <i> arrives after <span>`, for the faults of [`with_network_faults`](#with_network_faults) (D-2216, D-2220). A delay line numbers the pieces of its write from 1, as `in <p> pieces` counts them, and writes its span as `duration::show` does: `1ms`, `10ms`, `100ms`, `1s`, `10s` or `60s` (D-2234).

   The place of a line of the network is that of its decision point. A decision inside `std::http` keeps the line of its `net::` operation, located at the innermost call outside `std` that is still on the fiber's stack, as for any wait inside `std` ([§10.4](../spec/10-concurrency.md#104-detached-fibers), D-1059, D-2221). For a client call that is the code's call, such as that of `http::get`, also when that call is a tail call, since the client functions of `std::http` keep their caller's frame (D-2235). On the fibers of a server's connections it is `<unknown location>`, and so it is for the accept loop of a `serve` or `serve_on` called in tail position, which keeps no frame, as D-1059 gives it ([`std::http`](http.md)).

   The text of these lines is informative (D-1808).
4. **What ended the case.** The panic report of the failing fiber, as `fiber::show` gives it. Or the debug text of the `Err` that a `try_` body returned. Or `all fibers are blocked` and one line `  blocked in <operation> at <location>` per blocked fiber, as in [§10.4](../spec/10-concurrency.md#104-detached-fibers). Or `case did not finish in 100000 decisions`. Or `process::exit called with status n`. Or the panic report of a detached fiber that panicked, or, on the thread backend, that of a case that spawned a fiber, armed a timer or opened a socket (D-2036, D-2215). A [machine](#machines) that finds a difference panics, located at the call of `run_sequential` or `run_parallel`: `command <k> gave a result that the model does not expect`, with its `result:` and `expected:` lines, or `no order of the commands gives their results from the model`, with one line for each start and each return of the commands of `run_parallel`'s lists (D-2196). The first of a deadlock, the limit, an exit, a detached fiber's panic and, on the thread backend, the panic of a spawn, a timer or a socket ends the case at once and takes the place of how the body ended (D-2028, D-2049). In a report of `property is not deterministic`, the rerun's world lines follow its draws (D-2029), and this part is the ending of the rerun when the rerun ended with a panic of its body or an `Err`, and otherwise, when it passed, read past its record or above a bound, or was skipped, the ending of the earlier failing run (D-1998).
5. **The last line.** `seed: <seed>  replay: <token>`, with the seed of the run, so that `cheby test --seed <seed>` with a filter runs the property again, and the token of the shrunk case for [`with_replay`](#with_replay).
6. **The backtrace.** Under `cheby test` with `CHEBY_BACKTRACE=1`, when the reported run ended with a panic, the block ends with that panic's backtrace, as [§11.6](../spec/11-errors-and-panics.md#116-panic-and-todo) gives it (D-1979). It holds the frames of the property's body and of what the body called, and none of the frames of `std::property`, `std::random` and `std::fiber` that run the case (D-1999). The cut falls at the frame of the case's scope, and inward of it those modules' frames go up to the first frame of other code, so frames of them that the body called stay, and a panic in a function given to a generator while `for_all` draws keeps that function's frames and those of `std::gen` (D-2009). When only those modules' frames are inward of the case's scope, the innermost stays unless it is one of `std::property`, such as `in std::fiber::raise`, and when it is one of `std::property`, because tail calls replaced the body's frames, as when the body ends in a call of `result::expect` through a function value, the backtrace is `backtrace:` and the line `  <no frames: tail calls replaced the body's frames>`. A walk that stops inside the body is kept whole, with its `(N more frames)` line (D-2020). The cut works the same under `--release`, where a copied closure keeps the name of its function (D-2019). The other hosts print the same backtrace after the report, and none of the property's own panic (D-1990). A report of `property is not deterministic` has one only when its rerun ended with a panic of its body (D-1998). A case keeps the backtrace of the panic that ended the body's fiber, or of the detached fiber's panic that ended the case. When `perform` panics on a fiber of `run_parallel`'s lists and the panic is raised again on the calling fiber, the case keeps the backtrace of the fiber where it was first raised (D-2199), and so does any later raise of that panic, by the body or by a detached fiber whose panic ends the case (D-2209, D-2210). The frames of `std::property` that run a machine, between the frames of `perform` or `expect` and those of the code that called the machine, are not shown (D-2208, D-2211), and a list's fiber left with only the runner's frames keeps its innermost one when it is not `std::property`'s (D-2213). A deadlock, an exit and the limit have none, and a backtrace of a panic raised on a spawned fiber loses only the outer frames of those three modules (D-2053).

Every number in a report is a count, so the report is the same on every run and on every machine (D-1805).

## The world of a case

A case is a function of its record: the same choices give the same run. The rules of this section make that true for code that spawns fibers, waits, reads clocks and uses the network (D-1832). They apply inside a case only. Code outside a property, also in the same test, runs as it always does.

### Schedules

The fibers of a case act one at a time. A fiber is switched out only at a **decision point**, and there a choice of the case picks which fiber acts next (D-1833, D-1834). The other tests of the run still go on in parallel.

| Decision points                                                                                    | Native | JS  |
| -------------------------------------------------------------------------------------------------- | ------ | --- |
| the acting fiber waits or ends                                                                     | yes    | yes |
| `channel::send`, `channel::receive`, `selector::select`, and the other waits of `std::channel`     | yes    | yes |
| `fiber::join`, `fiber::yield_now`, the close of a `scope` or a `timeout`                           | yes    | yes |
| `time::sleep`, `time::sleep_until`                                                                 | yes    | yes |
| the operations of `std::net`, and `io::read_line`                                                  | yes    | yes |
| the operations of `std::file` and the file functions of `std::io`                                  | yes    | no  |
| `process::wait`, the reads and writes of a child's pipes, the end of `with_child`, `run`, `output` | yes    | yes |
| starting a child of `std::process`                                                                 | yes    | yes |
| `fiber::spawn`, `spawn_with_stack`, `spawn_detached`, `fiber::cancel`                              | yes    | no  |
| `channel::send_now`, `channel::receive_now`, `selector::select_now`                                | yes    | no  |
| a write to standard output or standard error                                                       | yes    | no  |
| a reading of the case's clock                                                                      | yes    | no  |

- On JS a decision point is a real suspension point ([§12.3](../spec/12-targets-and-ffi.md#123-javascript)), since nothing can switch a fiber between two of them there. It is one also when the operation need not wait. So a recorded schedule belongs to the target that wrote it (D-1835). Starting a child of `std::process` suspends on JS, so it is one there too (D-1971, D-2273). The operations of `std::file` and the file functions of `std::io` are synchronous calls of the host on JS, so they are no suspension points and no decision points there (D-2273). Nor are `net::close` and `net::close_listener`.
- On JS `channel::send_now`, `channel::receive_now`, `selector::select_now` and a reading of the case's clock switch no fiber, but each counts toward the limit of 100,000 decisions and delivers a cancellation, so a loop that only polls ends with the case (D-2313).
- On JS a read of standard input and the `Promise` of a foreign function keep the turn of their fiber, unless foreign code calls back into the case meanwhile. A function that the case passed to foreign code starts fibers of the case while the case is open, and does nothing after (D-2314).
- The yield checks at function entries switch nothing inside a case. A handle that its last release closes is no decision point, and neither is making a handle or adding an arm: `channel::new`, `selector::new`, `selector::receive` and `selector::after`. A reading of a clock that the code provides in context is none, nor are `process::interrupt`, `terminate`, `kill`, `close`, `stdin`, `stdout` and `stderr`. A `time::sleep` of zero or less is one, though it arms nothing, and `time::sleep_until` is two when its deadline is ahead, the reading of the clock and the sleep, and otherwise the reading alone (D-2043).
- Every operation of `std::net` but `net::local_port`, which only reads the port that its handle keeps, is a decision point: `listen`, `accept`, `connect`, the TLS connect of an `https` request, `read_bytes`, `write_bytes`, `shutdown_write`, `close` and `close_listener`. A write in pieces takes one more decision before each piece after its first (D-2217, D-2218). How many bytes a read takes, how many pieces a write is split into and the faults of [`with_network_faults`](#with_network_faults) are choices of the case that are recorded and count no decision of their own, as the arm of a select does not (D-2224).
- The candidates at a decision point are the fibers of the case that can act, the body's fiber and every fiber spawned in the case, scoped or detached, in the order the case spawned them, with the fiber that acted last first. So the first option is to let the same fiber go on, and a shrunk schedule has the fewest switches (D-2044).
- At `fiber::yield_now` the yielding fiber is the last candidate instead, so the first option lets another fiber act when one can, and a loop that yields until another fiber acts finishes on a shrunk schedule (D-2033).
- Which ready arm a `selector::select` takes is a choice of the case as well. It is recorded, but it counts no decision of its own, since the select's decision point counted one (D-1834, D-2075).
- When no fiber of the case can act and one waits on a child process, the first fiber that the system wakes acts, with no choice (D-2044).
- When no fiber of the case can act and the case fires its timers, the fiber that acts next is a choice of the case among the fibers that can then act, in the order above: those that the firing woke and any that the system woke meanwhile. It counts as a decision. When only one fiber can act, it acts with no decision, and nothing is counted (D-2079, D-2086). This choice offers no early firing under [`with_timer_races`](#with_timer_races), since the woken fiber's next decision point offers one (D-2096).
- A draw runs without a switch, unless the drawing fiber must wait (D-2054).
- A case that passes 100,000 decision points fails as one that did not finish. Every decision counts, also one with a single candidate, so a body on one fiber that prints 100,000 lines fails so too (D-2037). Code that reaches no decision point at all, such as a loop that only computes, cannot be stopped by a timer of the case, not by a `fiber::timeout` in the body either, and hangs its test, unless a cancellation from outside the case, such as a timeout around the property, stops it (D-1837, D-2058).

A property can run every schedule of a case within a bound, where the rules above draw one (D-2356):

- A setting beside [`with_timer_races`](#with_timer_races) takes a bound on switches and a body. A property started under it runs, for each of its cases, every schedule within the bound. A schedule is the case's choices of which fiber acts next and of which ready arm a `selector::select` takes. The values of the case are drawn once and are the same in each of its schedules.
- A decision counts toward the bound when its choice is not the fiber that acted last although that fiber is a candidate. A decision where the acting fiber waits or has ended counts nothing, and every candidate there is tried. So a pass says that no schedule with at most that many switches away from a fiber that could go on fails (D-2357).
- The property runs at most a fixed number of schedules for one case. When it reaches the number before the schedules within the bound are done, the property fails and reports the number, so a pass never means less than the claim above (D-2358).
- The choices of [`with_timer_races`](#with_timer_races) and [`with_network_faults`](#with_network_faults) stay drawn. A failing schedule is shrunk, reported and written to the failure file as any failing case, and its token replays it. Each target runs the schedules of its own decision points (D-2359).

> **Open (OQ-property-1):** The setting's name, the limit on schedules for one case, and whether `cheby test` has options for them. _Proposed:_ `with_all_schedules(switches, body)`.

_Note:_ the setting is not built yet.

### Time

A case has its own clock and timers (D-1836).

- The clock starts at 2000-01-01T00:00:00Z, and its monotonic reading at `instant::from_origin(duration::zero)`. It moves only when a timer fires, to that timer's deadline. So a `time::sleep` of an hour returns at once, an hour later.
- A timer fires only when no fiber of the case can act. Then every timer at the earliest deadline fires, in the order they were armed, and the firing is no choice of the case (D-2045). Which of the fibers it woke acts next is one, as [Schedules](#schedules) says (D-2079). [`with_timer_races`](#with_timer_races) lets a timer fire earlier.
- While a fiber of the case waits on a child process, a timer fires only once its span, from the case's clock to its deadline, has also passed in real time while the case was idle. The idle time adds up from the later of the clock's last move and the timer's arming, and time while a fiber of the case acts does not count. The clock then jumps to the deadline. A wait for the lock of a standard stream that a fiber outside the case holds counts the same way. So a `fiber::timeout` around `process::output` still bounds the wait for a child that is silent, also one that writes often, and the case takes at least the span in real time (D-2031, D-2065, D-2069, D-2082).
- `time::now`, `time::monotonic`, `time::elapsed` and `time::sleep_until` read the case's clock, and so do `time::now_on` and `time::monotonic_on` when given `time::system_clock()`. A clock that the code provides in context, in the body or around the property, still wins for the functions that read the context. Timers always follow the case's clock.
- A loop that waits by reading the clock never sees it move, except under [`with_timer_races`](#with_timer_races). It passes decision points, so it ends as a case that did not finish (D-1837, D-2059).
- An `Instant` read outside the case is only a number inside it: `time::elapsed` of one can be negative, and a span between readings on the two sides means nothing (D-2059).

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

A case is deadlocked when the acting fiber must wait, no fiber of the case can act and no timer of the case is pending. A fiber that waits on a child process waits on the outside world, so a case in which one does is not deadlocked (D-1971). Nor is one in which a fiber waits for the lock of a standard stream that a fiber outside the case holds (D-2065). A deadlock is a failure of the case, found at once: the case's fibers are cancelled and unwind, and the property shrinks the case and reports the blocked fibers, detached ones included (D-1838, D-2049). User code still cannot catch a deadlock ([§10.4](../spec/10-concurrency.md#104-detached-fibers)). Under `cheby run` such a property ends as a panic, with status 101.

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

- **Detached fibers.** A fiber that a case spawns detached ends with the case: it is cancelled and unwinds when the body has returned, and the drop functions of user external types run. A panic in a detached fiber of a case fails the case at once, where outside a case it is only printed: the report shows that panic, and the body's fiber is cancelled (D-1839, D-2028). Two panics are printed instead, as outside a case, and never fail the case, because no ending records them: one while the case drains after a cancellation from outside with no ending recorded, and one during the finish of a case whose body returned a value or that was skipped. Under `cheby test` they go to the test's output, not to the case's own, which a generated case drops (D-1962, D-2078, D-2084, D-2090). One during the finish of a case whose body returned `Err`, failed or panicked is dropped: the report shows why the case failed, and the print would come again with every shrink run (D-2090).
- **The end of a case.** A case has one ending, the first of a deadlock, the limit, an exit, a detached fiber's panic and, on the thread backend, the panic of a spawn, a timer or a socket that the case does not control (D-2036, D-2215). It takes the place of how the body ended. The fibers of the case then unwind one at a time, and nothing more is recorded: a detached fiber's panic after the ending is dropped, and so is an ending after a panic of the body that no scope of the body catches (D-2049, D-2050, D-2070). When a scope of the body catches the body's panic, an ending that came while the body unwound to that scope, such as a detached fiber's panic, stands instead, and the case reports it (D-2102). A detached fiber's panic that comes while no ending is recorded, in the drain after a cancellation from outside or in the finish of a case whose body returned a value or that was skipped, is printed, as the item above says, and one in the finish after a body that returned `Err` or failed is dropped (D-2078, D-2084, D-2090).
- **Handles stay inside.** An operation inside a case on a `Sender`, `Receiver`, `Selector`, `Fiber`, `Scope`, `File`, `Listener`, `Connection`, `process::Child`, `process::Reader`, `process::Writer` or `digest::Hasher` that was made outside the case panics with `a <kind> from outside the case was used inside it`, such as `a Sender from outside the case was used inside it`, located at the call in the code that used it (D-2032, D-2055, D-2194). A `Scope` from outside is checked where a fiber spawns into it, cancels it or interrupts it, and the close of a scope checks no handle (D-2063). A tail call to such an operation keeps its caller's frame for this when the operation calls no function value on the calling fiber, as `channel::receive_now`, `file::write`, `fiber::spawn` and `selector::receive` do and `selector::select` does not: a spawn hands its function to the new fiber, and an arm builder stores its own for a later `select` (D-1059, D-2076). A `Selector` built on a `selector::new` from outside panics at the first operation of the case on it, `selector::receive` and `selector::after` included, even when its arms are added inside. An arm on a `Receiver` from outside is checked at `selector::select` and `selector::select_now`, not when `selector::receive` adds it, and the panic names the `Receiver`: `a Receiver from outside the case was used inside it` (D-2055). The standard streams, `context::Context` values and values of user external types may cross. So a pool or a server that a test starts before its property cannot serve the property: each case starts its own. A logger that sends to a channel made outside panics too, so `log::capture` goes inside the body (D-1840).
- **Output.** Under `cheby test`, each case writes into a capture of its own, and what it writes to standard output and standard error is shown only for the run that the report shows, which is the confirming run. A passing property shows nothing of its cases. Label tables are not dropped. A fiber of the test outside the case writes to the test's capture as usual. A host that captures no output shows what every run writes (D-1816, D-1962).
- **Randomness and hashing.** Each case runs under a seeded stream and a hash seed of its own, the first two choices of its record, which shrinking never changes. So the host functions of `std::random` and the iteration order of a `Map` or a `Set` made in the case are the same when the case runs again, and differ from case to case. This holds from wave 1 (D-1814, D-1815, D-1961).
- **Child processes.** A case may start a child with `std::process`. The start and the waits on the child are decision points, a wait on a child never counts as a deadlock, and the case's children are killed and reaped when it ends, with their inherited output in the case's capture. Which child is ready first is the system's choice, so such a case may fail as not deterministic (D-1971).
- **Files and exits.** File operations, reads of standard input and `@blocking` foreign calls run inside their fiber's turn. `file::with_temp_dir` makes its directory under a parent that is removed when the case ends (D-2057). A property that reads standard input may fail as not deterministic. `process::exit(n)` fails the case with `process::exit called with status n`, where n is the status the host would get, so `exit(300)` gives `status 255`. It flushes nothing and ends no program, under every host, and also on a detached fiber. No signal reaches a `process::until_interrupted` scope that a case opened (D-1841, D-2056).

### The network

Inside a case `std::net` works on listeners and connections in memory, so a server and its clients can run in one case, and `http::serve` and the client of `std::http` with them (D-1842, D-1843, D-2215). [`std::net`](net.md#inside-a-case-of-a-property) has the full rules.

- The network of a case is closed: `net::connect` reaches only a listener of the same case, and fails with an error for which `io::is_connection_refused` holds when there is none.
- A host is only a name, and no name is looked up. Names compare without ASCII case, and IP literals compare as addresses in their canonical form, so `::ffff:127.0.0.1` is `127.0.0.1`; any other spelling, such as `localhost.`, `127.1` or `[::1]`, is a name of its own, which does not name the local host, so it reaches only a listener on that same name or on the wildcard (D-2228). `localhost`, `127.0.0.1` and `::1` are one host, and `0.0.0.0` and `::` are one wildcard, which accepts every name; a connect to the wildcard reaches only a listener on it (D-2228). A wildcard listener and any other listener on the same port are address in use (D-2219, D-2225).
- Port 0 takes the ports from 49152 upward, never one twice, so `net::local_port` gives the same number when the case runs again (D-2225).
- A `net::connect` completes into the listener's backlog before any `net::accept`, and waits while 128 connections are unaccepted (D-2219).
- A `net::read_bytes` may return fewer bytes than are there, though at least one, and a `net::write_bytes` may deliver its data in up to 8 pieces, so another fiber can act between them. A write returns when every piece is delivered, and waits while 64 KiB of its connection's data sit unread. A correct program handles all of this on a real network too. The first option of each choice is a whole read and a single piece (D-2217, D-2224). The first `length % count` pieces of a split are one byte longer than the others (D-2232). When the peer closes between two pieces, the write fails with a reset at the next piece, and the pieces before it stay delivered (D-2231).
- A `net::close` with unread data resets the peer, which first reads the data that had arrived and then gets the reset (D-2219). A second `net::shutdown_write` on the same end returns `Ok(Nil)` (D-2229).
- A fiber that waits in `net::accept`, `net::connect`, `net::read_bytes`, `net::write_bytes` or `net::shutdown_write` and that nothing can wake is blocked, and has its line in the report of a deadlocked case (D-1838, D-2223).
- [`with_network_faults`](#with_network_faults) adds refused connects, resets and delays.
- An `https` request inside a case fails with an error for which `http::is_tls` holds, since nothing in a case speaks TLS. It takes the decision of a connect, needs no listener and sends nothing (D-2226). On JS, `http::send` and `http::serve` run over the case's network too, on every host, browsers included (D-2263).
- The finish of a case clears its network after its timers. When a fiber that the finish cannot stop dissolves the case (D-2051), the listeners and connections that the fiber holds keep working, as pipes in memory that draw no choices (D-2222).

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

Inside a case, draws commands one after another, each from `machine.command` of the model's current state. For each command it calls `perform`, which runs the command against the real system, then `machine.expect`, and compares the two results by `==`. The first difference fails the case. The number of commands is drawn like the length of a list, at most 100, and each command is a draw of its own. Each step, the command's draw, `perform`, `expect` and the comparison, is one span of the case's record, so shrinking removes whole commands, together with the draws of their `perform`, and draws the commands after them again from the model (D-2205). Each run draws its commands from the model again, so a machine needs no preconditions (D-1844, D-2201). A case that draws no command runs and counts toward the cases, as one whose `gen::list` draws an empty list does, so a machine whose commands are always rejected passes rather than giving up (D-2207).

The function carries `@std_call_site`, so its panics and the lines of its commands name the place of its call (D-2197). Each command has a line among the draws of [the report](#the-report), `  command <k> at <place>: <command>`, numbered from 1 for each call, and an entry of `cheby.failures` keeps it as a `draw:` line. A difference fails the case with this panic, located at the call (D-2196):

```
command <k> gave a result that the model does not expect
  result: <the result of perform>
expected: <the result of expect>
```

The record of such a failure ends at the failing command. A strict replay, of an entry of `cheby.failures` or of a token under [`with_replay`](#with_replay), whose step of a machine would read past the end of the record reads a stop there: the commands of that call end, and a list of `run_parallel` drawn there is empty. So once the system is fixed, the entry or the token of a machine's failure replays and passes, and the entry is kept as a passing one. A read past the end anywhere else still cannot be followed (D-1829, D-1963, D-2206). The confirming run of a failure (D-1806) is a strict replay too, so a body that calls its machine in only some runs is reported as a failure that repeated, not as `property is not deterministic` (D-2212).

A `draw`, or another machine, may run inside `perform` (D-2204). With `CHEBY_BACKTRACE=1`, a panic inside `perform` or inside `expect` keeps the frames of `perform` or `expect` and the frames of the code that called `run_sequential`, and leaves out the frames of `std::property` between them (D-2208, D-2211). A panic of the comparison, when a result holds a function, is raised in runtime code, so its backtrace is the line `  <no frames: the panic was raised in runtime code>` of [§11.6](../spec/11-errors-and-panics.md#116-panic-and-todo), as for any `==`, and shows no frame of `std::property` either. A panic that `run_sequential` raises itself, when it is called in the body's tail position, has the backtrace with no frames of D-2020 (D-2199).

- **Panics:** outside a case, with `` `property::run_sequential` called outside a case ``, and inside a generator, or on a fiber of the case while another fiber's draw is open, with `` `property::run_sequential` called inside a generator `` (D-1966, D-2054). `==` panics when a result holds a function value or a handle, located at the `==` in `std/property.cheby` (§3.13, D-2204). A command that its generator rejects ends the case as skipped, as a rejected draw does, with `` a command of `property::run_sequential` was rejected, so the case is skipped `` (D-2197). A case whose first step draws no command is not skipped (D-2207).

### `run_parallel`

```cheby
pub fn run_parallel<M, C, R>(machine: Machine<M, C, R>, fibers: Int, perform: fn(C) -> R)
```

Inside a case, draws and runs a prefix of commands as [`run_sequential`](#run_sequential) does. It then draws one list of commands for each of `fibers` fibers, all on the calling fiber before any of them runs, each from the model's state after the prefix and advanced by its own expected states. A `fibers` below 2 counts as 2. With `n` the number of fibers after that rule, a list holds at most `8 / n` commands, rounded down, or 1 when that is 0, so the lists hold at most 8 commands in all, and the fibers past the eighth have none. It spawns one fiber for each list, the empty ones included, runs each list on its fiber, and joins them (D-2202). A step of the prefix is one span of the case's record, as a step of `run_sequential` is. A command of a list is drawn before any fiber is spawned, so its span holds its draw only: the draws of its `perform` on the list's fiber are spans of their own, which shrinking may keep (D-2205). The case passes when some order of those commands gives the observed results from the model, where the order keeps each fiber's own order and never puts a command before one that had returned before it started (D-1845). So it checks that the system is linearizable. The schedule of the fibers is part of the case, so a race found this way replays and shrinks.

The starts and returns are ordered by a count of the case that each fiber advances and reads around its call of `perform`, which is no decision point. The search tries the orders depth-first and calls `machine.expect` for each, so a panic of `expect` or of `==` during the search fails the case as a panic of the body does (D-2203). When no order fits, the case fails with a panic located at the call, followed by one line for each start and each return of a command of the lists, in the order they happened, with the fibers numbered as in the world's lines (D-2196). For example, after a prefix of two commands:

```
no order of the commands gives their results from the model
  fiber 2 (list 1) started command 3
  fiber 3 (list 2) started command 4
  fiber 3: command 4 gave Some(1)
  fiber 2: command 3 gave None
```

The spawns and joins of the lists' fibers and the close of their scope are named by `property::run_parallel` at its call, in the world's lines and in a deadlock's lines, and the decisions inside `perform` keep their own (D-2198). When `perform` panics on a fiber of a list, the other fibers of the lists are cancelled, and the case fails with that panic, whose backtrace under `CHEBY_BACKTRACE=1` is that fiber's (D-2199), without the frames of `std::property` between `perform`'s and the fiber's start. When none is left, because `perform` called a kernel that panicked in tail position, the backtrace is `backtrace:` and the line `  <no frames: tail calls replaced perform's frames>` (D-2208). When only the runner's frames are left and the innermost is not one of `std::property`'s, such as `in std::fiber::raise` when `perform` raises again in tail position a panic it caught from a fiber it spawned, that frame stays, with the walk's last line, as for the body (D-2020, D-2213). A panic of `perform`'s own code, caught on the list's fiber and raised again there, keeps the backtrace of the place where it was first raised (D-2214). A panic of `expect`, while the lists are drawn on the calling fiber or while the order is searched for, keeps the frames of `expect` and those of the code that called `run_parallel`, and leaves out the frames of `std::property` between them, so no frame of `std::list` shows there either (D-2211). A panic of the comparison in the search for an order is raised in runtime code and has the no-frames line of §11.6, as under `run_sequential`. Every `fiber::raise` in the case of a panic whose message and location equal those of a panic that a list's fiber ended with takes that fiber's backtrace, the latest one when several match. So a body that catches `run_parallel`'s panic in a scope of its own and raises it again shows the list's frames too (D-2209), and so does the report of a detached fiber's panic that ends the case, when `run_parallel` ran on that fiber (D-2028, D-2210). A panic that `run_parallel` raises itself, when it is called in the body's tail position, has the backtrace with no frames of D-2020 (D-2199).

- **Panics:** outside a case and inside a generator, as `run_sequential` does, with its own name, and a rejected command skips the case in the same way (D-2197). On the thread backend, until M6, its first spawn fails the case with `a case spawned a fiber, and controlled cases are not built yet` (D-2036, D-2202).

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

From 1.0 on, the promise of [§1.6](../spec/01-overview.md#16-stability-and-licensing) covers the functions and types of this module and of `std::gen`, the syntax of the failure file ([§13.6](../spec/13-tooling.md#136-tests)), the start of a case's clock and the port numbers of a case's network. It does not cover which cases a seed gives, how values are distributed, what a shrink ends at, the limits (2,000 runs, 10,000 choices, a nesting of 500, 100,000 decision points, ten skips per case), the strategy that draws a schedule, the encoding of a token, the number of a machine's commands, or the text of the command lines, of the machines' failure lines and of the world's lines in a report. So a seed, a token and an entry of the failure file are valid for one toolchain version (D-1808).
