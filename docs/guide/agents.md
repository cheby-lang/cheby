# Writing Cheby: a guide for coding agents

Cheby is a statically typed, expression-oriented language with immutable data, pattern matching and
lightweight fibers. Its syntax looks like Rust and its semantics are closer to Gleam, so code
written from habit is usually wrong in a few places. Check instead of guessing: the commands below
answer most questions in one call.

## The loop

```sh
cheby check                        # check the package around the current directory
cheby check --fix                  # apply the fixes the compiler is sure of, then check again
cheby check --format json          # diagnostics as one JSON object per line, on standard error
cheby doc list::map                # a standard-library function: signature and doc comment
cheby doc std::list                # every item of a module, with one sentence each
cheby doc std                      # the modules of the standard library
cheby doc parse                    # every item with that name, or with it in its name
cheby explain E0042                # the long explanation of a diagnostic code
cheby run                          # run `main`
cheby test                         # run the `test` blocks and the examples in doc comments
cheby test --report-failures-only  # only the failures and the summary
cheby verify                       # prove the contracts of the modules that `[verify]` names
cheby doc                          # write the package's HTML documentation
cheby fmt                          # format every file of the package
```

One file needs no package. `cheby check probe.cheby`, `cheby run probe.cheby` and
`cheby test probe.cheby` take a lone file, which may import the standard library only.

Read the `help:` line of a diagnostic before you change anything else: it usually names the Cheby
form of what you wrote. After a syntax error in one module, the modules that import it are not
checked, and a `note:` line names them. Look a function up with `cheby doc` before you call it:
names such as `len`, `reduce` or `to_string` are not Cheby's. The standard library's sources are
not on disk: when a diagnostic names a file such as `std/set.cheby`, ask `cheby doc std::set`
instead of opening it. Run `cheby fmt` before you call the work done.

## What is different

- There is no `if`, `for`, `while` or `loop`. Branch with `case`, and iterate with recursion or
  with the functions of `std::list`. A guard in an arm is `when`: `n when n > 3 => …`.
- Each arm of a `case` is on its own line, with no `,` after it.
- There is no `return`. A block's value is its last expression. Leave early with
  `guard cond else { … }` or `let guard pattern = value else { … }`.
- Nothing is mutable, and a name cannot be bound twice in a scope: every `let` needs a new name.
  Functions, constants and imported modules are names too, so a parameter or a `let` cannot
  reuse one: after `import std::list`, `let list = …` is an error.
- There are no methods. Call the module's function: `list::length(xs)`, not `xs.length()`.
- A pipe needs a hole: `xs |> list::map(_, f)`. Only a function of one parameter is piped bare:
  `xs |> list::length`.
- Function calls nest at most three deep: `f(g(h(x)))` is the limit. Write a longer chain as a
  pipeline, or bind an inner call with `let`.
- Errors are values: `Result` and `Option`. There is no `?`, no `null` and no exception. Chain
  with `use x <- result::try(…)`. `panic` and `todo` are not functions: they take a message
  after `as`, as in `panic as "bad input"`.
- `Bool` is `True` and `False`, the value with no information is `Nil`, and types and constructors
  start with an upper-case letter: `Int`, `String`, `List<Int>`, `Some(1)`.
- The types of std modules are written with their module: `map::Map<String, Int>` after
  `import std::map`.
- A top-level function has a full signature. Types are inferred only inside bodies.
- A string interpolates names and fields only: `"{name}"`, `"{user.name}"`, and `"{value:?}"` for
  debug output. Bind any other expression to a name first.
- A tuple has no `.0`. Take it apart with a pattern: `let (a, b) = pair`.
- Comments are `//`. `///` documents the item below it and `//!` the module.
- Imports come before the first item, in up to three blocks with a blank line between them: `std`,
  other packages, then the package's own modules, each sorted by path. `cheby fmt` and
  `cheby check --fix` put them in order.
- There are no semicolons, and indentation is two spaces. `cheby fmt` gives the one accepted form.
- A line continues after an operator, not before one: end the line with `+` or `==`, and do not
  start the next one with it. Only `|>`, `&&` and `||` may start a line.

## Data, `case` and recursion

```cheby
//! Shapes and their areas.

import std::io
import std::list

type Shape {
  Square(Int),
  Rectangle { width: Int, height: Int },
}

fn area(shape: Shape) -> Int {
  case shape {
    Square(side) => side * side
    Rectangle { width, height } => width * height
  }
}

/// Adds the areas up by recursion.
fn total(shapes: List<Shape>, sum: Int) -> Int {
  case shapes {
    [] => sum
    [first, ..rest] => total(rest, sum + area(first))
  }
}

/// The same with the standard library, through a pipe.
fn total_piped(shapes: List<Shape>) -> Int {
  shapes
  |> list::map(_, area)
  |> list::sum(_, 0)
}

/// A `case` without a subject takes the first condition that holds.
fn size(n: Int) -> String {
  case {
    n < 10 => "small"
    n < 100 => "medium"
    _ => "large"
  }
}

fn main() {
  let shapes = [Square(2), Rectangle { width: 2, height: 3 }]
  let sum = total(shapes, 0)
  let word = size(sum)
  io::println("{sum} is {word}")
}

test "both totals agree" {
  let shapes = [Square(3), Rectangle { width: 1, height: 4 }]
  assert total(shapes, 0) == 13
  assert total_piped(shapes) == 13
}
```

## Errors and early exits

```cheby
//! Adding numbers that arrive as text.

import std::int
import std::result
import std::string

type ParseError {
  NotANumber(String),
}

fn parse(text: String) -> Result<Int, ParseError> {
  result::map_error(int::parse(string::trim(text)), fn(_) { NotANumber(text) })
}

/// `use` binds the `Ok` value and returns the `Err` at once.
fn add(a: String, b: String) -> Result<Int, ParseError> {
  use x <- result::try(parse(a))
  use y <- result::try(parse(b))
  Ok(x + y)
}

/// `let guard` leaves the function when the pattern does not match.
fn first_or_zero(xs: List<Int>) -> Int {
  let guard [first, ..] = xs else {
    0
  }
  first
}

test "add parses both sides" {
  assert add("1", " 2 ") == Ok(3)
  assert add("1", "x") == Err(NotANumber("x"))
  assert first_or_zero([]) == 0
  assert first_or_zero([7, 8]) == 7
}
```

## Interfaces and JSON

```cheby
//! Books, read from JSON and written to it.

import std::json
import std::json::decode

type Book {
  title: String,
  pages: Int,
}

interface Priced {
  fn price(item: Self) -> Int
}

/// `Book` meets `Priced` by having this function.
fn price(book: Book) -> Int {
  book.pages * 2
}

fn total<T: Priced>(first: T, second: T) -> Int {
  Priced::price(first) + Priced::price(second)
}

fn to_json(book: Book) -> json::Json {
  json::object([("title", json::string(book.title)), ("pages", json::int(book.pages))])
}

fn decoder() -> decode::Decoder<Book> {
  decode::object2(
    fn(title, pages) { Book { title, pages } },
    decode::field("title", decode::string()),
    decode::optional_field("pages", 0, decode::int()),
  )
}

test "a book survives JSON" {
  let book = Book { title: "Tea", pages: 90 }
  let text = json::to_string(to_json(book))
  assert json::parse(text, decoder()) == Ok(book)
  assert total(book, book) == 360
}
```

- There is no `impl` and no `derive`. A type meets an interface when the module that declares it has
  the interface's functions, with the type in place of `Self`.
- An interface's function names its parameters, as any function does: `fn price(item: Self) -> Int`,
  not `fn price(Self) -> Int`. The type's function may use other names.
- Call the function through the interface, `Priced::price(first)`, where the type is a parameter.
- JSON is read by a decoder that you write and written by functions that give a `json::Json`. A
  decoder reports every value that does not fit, with its path.

## Documentation and its examples

`///` before an item and `//!` at the top of a file are Markdown. A code block in them is an example
that `cheby test` compiles and runs, so give each `pub` function one. Tag it `cheby`, so that an
editor colours it.

````cheby
//! Prices in cents.

import std::list

/// The sum of `prices`.
///
/// ```cheby
/// assert script::total([100, 250]) == 350
/// ```
pub fn total(prices: List<Int>) -> Int {
  list::fold(prices, 0, fn(sum, price) { sum + price })
}

/// The first price. It panics when there is none.
///
/// ```cheby should_panic
/// let _ = script::first([])
/// ```
pub fn first(prices: List<Int>) -> Int {
  case prices {
    [] => panic as "no prices"
    [price, ..] => price
  }
}
````

- An example is a module of its own that already imports the documented one, here `script`, the
  name of a lone file's module. So write `prices::total` in `src/prices.cheby`, and the package's
  name in `src/main.cheby`. Import everything else the example uses. `priv` items are out of its
  reach.
- It ends as a test does, with `Nil` or a `Result`: use `assert`, or `let _ =` for a value you do not
  need.
- After `cheby` may come `should_panic`, `compile_fail`, `no_run` for what must not run in a test,
  such as a server, `ignore`, and `native` or `js` for one target. Give a block that is not Cheby
  code another tag, such as `text`.
- The report names an example after its item: `doc total`, then `doc total 2`. `cheby check` does not
  look at examples, so run `cheby test` after you change one.
- `cheby doc` writes pages of the `pub` items to the directory of `[doc] output` in `cheby.toml`,
  which a new package sets to `docs`. To publish them, commit that directory and choose the branch
  and its `/docs` folder in the settings of GitHub Pages. Do not edit the pages: the next run
  replaces them.

## Property tests

A property test checks a rule on many drawn values. Write it in a `test` block with
`std::property`, and draw the values from the generators of `std::gen`, which `cheby doc std::gen`
lists. The generators of the standard library's other types are in five modules under it:
`std::gen::collections` for the sorted, ordered and multi maps and sets and for heaps,
`std::gen::clock` for durations, instants and timestamps, `std::gen::text` for JSON values, URLs
and file paths, `std::gen::web` for HTTP, and `std::gen::system` for process results and log
levels.

```cheby
//! Insertion into a sorted list, and the rules it keeps.

import std::gen
import std::gen::collections
import std::list
import std::property
import std::sorted_set

/// Inserts `item` into the sorted list `items`, so that it stays sorted.
fn insert(items: List<Int>, item: Int) -> List<Int> {
  case items {
    [first, ..rest] when first < item => [first, ..insert(rest, item)]
    _ => [item, ..items]
  }
}

fn is_sorted(items: List<Int>) -> Bool {
  case items {
    [a, b, ..rest] => a <= b && is_sorted([b, ..rest])
    _ => True
  }
}

/// Sorted lists, each built through `list::sort`, the function that keeps
/// their rule, as the `generator` of a type of your own builds its values.
fn sorted_list() -> gen::Generator<List<Int>> {
  gen::map(gen::list(gen::int_between(0, 99)), list::sort)
}

test "insert keeps the list sorted and adds one item" {
  let cases = gen::pair(sorted_list(), gen::int_between(0, 99))
  use (items, item) <- property::for_all(cases)
  let inserted = insert(items, item)
  assert is_sorted(inserted)
  assert list::length(inserted) == list::length(items) + 1
}

test "a sorted set lists its items in order" {
  let sets = collections::sorted_set_of(gen::int())
  use set <- property::for_all(sets)
  assert is_sorted(sorted_set::to_list(set))
}

test "a quotient and its remainder give the number back" {
  use <- property::check()
  let n = property::draw(gen::int_between(-1000, 1000))
  let d = property::draw(gen::int_between(-10, 10))
  property::assume(d != 0)
  let negative = n < 0
  property::label("negative: {negative}")
  assert n / d * d + n % d == n
}

test "insert puts 1 after [0], a case that a property found" {
  assert insert([0], 1) == [0, 1]
}
```

- `use x <- property::for_all(generator)` runs the rest of the block once for each drawn value.
  `use <- property::check()` lets the body draw several values with `property::draw`.
  `property::assume` skips a case, and `property::label` counts the cases in a table that is
  printed above the test's line.
- Calls nest at most three deep for generators too. Bind a nested generator with `let` first:
  `let values = gen::list(gen::option(gen::int()))`, then `use xs <- property::for_all(values)`.
- For a type of your own, the module of the type ships its generator as `generator`, or as
  `<type>_generator` when the module has several types. Build each value through the functions
  that keep the type's rules, as `sorted_list` does with `list::sort`.
- `cheby test` runs 100 cases of each property, the same ones on every run.
  `cheby test --cases 1000` runs more. `cheby test --seed random` runs other cases and prints
  `note: seed N`, and `cheby test --seed 42` runs the cases of seed 42 again.
- When a case fails, the property makes it as small as it can and reports it: a `draw at` line for
  each drawn value, the panic that ended the case, and a last line `seed: N  replay: TOKEN`. To run
  that one case again, put `use <- property::with_replay("TOKEN")` at the start of the test's block.
- `cheby test` keeps each failing case in `cheby.failures`, next to `cheby.toml`, and runs it
  first the next time. Commit the file or ignore it. `cheby test --prune-failures` removes the cases
  that no longer apply. A single file has no `cheby.failures`.
- Once a bug is fixed, pin it with a plain test written from the values that the report printed,
  as the last test above does. A case in `cheby.failures` that passes cannot tell a fixed bug from a
  test that changed.
- A case may spawn fibers, sleep and use `fiber::timeout`. Its fibers act one at a time, in an order
  that the case records, so a failing order replays too, and the report shows its switches to other
  fibers as `switch at` lines. The case has its own clock: `time::sleep` returns at once and moves
  it.
- Make channels, fibers, files and listeners inside the body. A handle made outside the case
  panics when the case uses it. A case whose fibers all wait on each other, with no timer pending,
  fails at once with `all fibers are blocked`.
- To test a system with state, such as a queue behind a channel, describe a model of it as a
  `property::Machine`: the model's first state, a generator of commands for a state, and what a
  command does to the model and gives back. `property::run_sequential(machine, perform)` draws
  commands, runs each with `perform` and fails at the first result that the model does not expect,
  as in the block below. The report shows each command as a `command <k> at` line.
  `property::run_parallel(machine, 2, perform)` runs commands from two fibers and fails when no
  order of them explains their results.
- A case may listen and connect: its sockets live in memory, so a server and its clients run in
  one case. A read may return fewer bytes than were sent and a write may arrive in pieces, so read
  in a loop until a message is whole. `property::with_network_faults` adds refused connects, resets
  and delays. On Windows a case cannot spawn a fiber, arm a timer or open a socket yet, and fails
  with a message that says so.

```cheby
//! A channel of three slots, checked against a model of a queue.

import std::channel
import std::gen
import std::list
import std::property

/// What a command gives: whether a send was taken, or what a receive took.
type Reply {
  Sent(Bool),
  Received(Option<Int>),
}

/// A queue of three slots. `Some(n)` sends `n`, which a full queue refuses, and
/// `None` takes the oldest value.
fn queue() -> property::Machine<List<Int>, Option<Int>, Reply> {
  property::Machine {
    start: [],
    command: fn(_) { gen::option(gen::int_between(0, 9)) },
    expect: fn(waiting, command) {
      case command, waiting {
        Some(n), _ when list::length(waiting) < 3 => (list::append(waiting, [n]), Sent(True))
        Some(_), _ => (waiting, Sent(False))
        None, [first, ..rest] => (rest, Received(Some(first)))
        None, [] => ([], Received(None))
      }
    },
  }
}

/// Runs `command` on the channel of `tx` and `rx`.
fn perform(tx: channel::Sender<Int>, rx: channel::Receiver<Int>, command: Option<Int>) -> Reply {
  case command {
    Some(n) => Sent(channel::send_now(tx, n) == Ok(Nil))
    None => case channel::receive_now(rx) {
      Some(Ok(n)) => Received(Some(n))
      _ => Received(None)
    }
  }
}

test "a channel of three slots is a queue of three slots" {
  use <- property::check()
  let (tx, rx) = channel::new::<Int>(3)
  property::run_sequential(queue(), fn(command) { perform(tx, rx, command) })
}
```

## Contracts and `cheby verify`

A contract says what a function needs and what it gives. Without a proof, a build checks it while
the program runs, and a broken one panics. Only an `ensures` clause of a function that returns by a
tail call to another function goes unchecked. `cheby verify` proves contracts for every value. Choose
the form by what the rule is about:

- **Input that may be wrong**: no contract. Look at it with `case` and return a `Result`. A broken
  contract is a bug of the program.
- **One value, in many places**: a refined type, such as `Cents` below.
- **The fields of a type together**: an `invariant`.
- **Parameters and the result together**: `requires` and `ensures`.
- **One example, an effect, or what a clause cannot say**: a `test`.

```cheby
//! An account that cannot be overdrawn.

type Cents = Int where n => n > 0

pub type Account {
  balance: Int,
}
  invariant account => account.balance >= 0

/// Takes `amount` out of `account`.
fn withdraw(account: Account, amount: Cents) -> Account
  requires amount <= account.balance
  ensures after => after.balance == account.balance - amount
{
  Account { balance: account.balance - amount }
}

/// The sum of `prices`, in the simplest form, for contracts to name.
fn total(prices: List<Int>) -> Int {
  case prices {
    [] => 0
    [first, ..rest] => first + total(rest)
  }
}

/// `sum` and all of `prices`, in constant stack.
fn add_all(prices: List<Int>, sum: Int) -> Int
  ensures result => result == sum + total(prices)
{
  case prices {
    [] => sum
    [first, ..rest] => add_all(rest, sum + first)
  }
}

/// Buys everything in `prices`, which may be any input.
pub fn buy(account: Account, prices: List<Int>) -> Result<Account, String> {
  let price = add_all(prices, 0)
  case price > 0 && price <= account.balance {
    True => Ok(withdraw(account, price))
    False => Err("cannot pay {price}")
  }
}

test "buy" {
  let account = Account { balance: 10 }
  assert buy(account, [3, 4]) == Ok(Account { balance: 3 })
  assert buy(account, [3, 8]) == Err("cannot pay 11")
}
```

What is written wrong first:

- Each clause has a line of its own between the signature and the `{`, which has one too. There is
  no comma. An `invariant` comes after the `}` of its type, not inside.
- `ensures` and `invariant` name the value they speak of: `ensures n => n >= 0`. There is no
  `result`, and no `old`, since nothing changes.
- A clause is a `Bool` expression. "If `a` then `b`" is `!a || b`, or a `case`. There is no
  `forall`: call a function, such as `list::all` or a recursive one of your own.
- `main` has no contract.

What the prover knows:

- It does no induction. What holds of every result of a recursive function stands in that function's
  own `ensures` clause, its accumulator included, as in `add_all`.
- Of a function with effects, it knows only the `ensures` clauses. Other functions are read by their
  bodies.
- Nothing of what `list::sum`, `int::pow` or `string::split` return. Use `list::fold` with an
  accumulator of a refined type, `fn(sum: Natural, n) { sum + n }`, or a recursive function.
- "Every element", by `list::all` or by a type such as `List<Cents>`, also of `rest` in
  `[first, ..rest]` and of a list such as `[first, ..others]`.
- At the default level an `Int` has no bounds, so overflow is not ruled out. `level = "strict"` in
  `[verify]` proves that too.

`cheby verify` needs a package whose `cheby.toml` names the modules, by their full paths:

```toml
[verify]
modules = ["my_app", "my_app::billing"]
```

It writes `cheby.proofs`, the list of the checks that builds leave out from then on. Commit the file
and never edit it. After a change of the code its old lines no longer count, and builds check again
until the next run. In CI, run `cheby verify --check`: it writes nothing and fails when a proof
fails or the file is out of date.

| Answer                     | What to do                                                                                                                 |
| -------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| E0090, disproved           | The note has values that break it. Decide whether the body or the contract is wrong, fix that, and keep the printed `test` |
| E0091, not modelled        | The proof needs more of a call's result: give the callee an `ensures` clause                                               |
| E0091, limit reached       | The code may be right. `assert` a fact on the way, make the function smaller, avoid products of two variables              |
| E0092, no measure          | A recursive function that a contract calls must end: `decreases n`, an `Int` that shrinks and stays at least 0             |
| E0093, cannot hold         | No value meets the contract, so a proof would say nothing. Correct the contract, not the body                              |
| `assumed the contracts of` | Nothing proved these functions. Add their module to `modules`, or test them if they are foreign                            |
| `left in the builds`       | Proved, but the check stays, as when its condition may panic. Nothing is wrong                                             |

Once all is proved, run `cheby verify --mutate`. It changes the bodies in small ways, and E0094 is a
change that the contract does not notice. Say what the result is, not only its bounds: `n >= a` also
holds of `a + 1`. If the contract leaves that open on purpose, pin it with a `test`. The line
`not changed` names the functions whose contracts promise nothing.

Never get a pass in one of these ways:

- **Weakening an `ensures` clause.** Correct the body, or give the prover the step it lacks.
- **Strengthening a `requires` clause.** It moves the failure to the callers. Handle the value in
  the body and return an `Option` or a `Result`.
- **Dropping a module from `modules`**, or lowering `level`. Leave the error and report which check
  is not proved and why: builds still make it.

A contract changes only when it does not say what was meant, and then you say so.
`cheby explain E0091` and its neighbours have more, and `trust.md` in the guide of Cheby's
repository, https://github.com/cheby-lang/cheby, lists what a proof rests on.

## Leaks

Data is immutable and counted, not traced, so ordinary values cannot form a cycle and are freed as
soon as their last use is past. Two things can still leak:

- A cycle through a channel, a fiber, a selector or a context. A channel whose buffer holds one of
  its own `Receiver`s keeps itself alive, and so does a fiber whose result holds its own `Fiber`.
  Never send a channel's own ends through it. Sending another channel's `Sender`, for a reply, is
  fine.
- A fiber that waits for ever, such as a detached fiber whose channel nobody sends to again. It
  keeps what it holds until the program ends, and nothing reports it while other fibers run. Spawn
  into a scope, and end a loop over a channel when `channel::receive` returns `Err(Nil)`, which it
  does once every `Sender` is gone, as below.

A toolchain built with debug assertions checks at exit. A program that ends with values still alive
prints these lines and exits with status 102, and `cheby test` fails the test that leaked with them:

```text
error: leak check failed: 2 objects are still live at exit
note: leaked 1 <Receiver>, and 1 object of other kinds
```

The second line names the channel ends, fibers and other handles behind the leak. The toolchain of
the release archives does not check, and on JavaScript the host frees cycles itself.

```cheby
//! A worker that ends when every sender is gone.

import std::channel
import std::fiber
import std::list

/// Adds up what arrives until every `Sender` is gone.
fn total(rx: channel::Receiver<Int>, sum: Int) -> Int {
  case channel::receive(rx) {
    Ok(n) => total(rx, sum + n)
    Err(Nil) => sum
  }
}

/// Sends each number. `tx` is released when this returns.
fn send_all(tx: channel::Sender<Int>, numbers: List<Int>) {
  list::each(numbers, fn(n) {
    let _ = channel::send(tx, n)
    Nil
  })
}

test "the worker ends once its sender is gone" {
  let result = fiber::scope(fn(s) {
    let (tx, rx) = channel::new::<Int>(4)
    let worker = fiber::spawn(s, fn() { total(rx, 0) })
    send_all(tx, [1, 2, 3])
    fiber::join(worker)
  })
  assert result == Ok(6)
}
```

## Capabilities

A package says in `cheby.toml` what its own code reaches outside the program. The standard
library's functions that open a file, a connection or a process from plain data need a capability,
and naming one in a package that does not declare it is a compile error:

```toml
name = "my_app"
version = "0.1.0"
capabilities = ["file-read", "env"]
```

| Capability    | Needed by                                                                |
| ------------- | ------------------------------------------------------------------------ |
| `file-read`   | `file::open`, `file::with_open`, `file::list_dir`, `io::read_file`, …    |
| `file-write`  | `file::create`, `file::rename`, `file::remove_file`, `io::write_file`, … |
| `net-connect` | `net::connect`, `http::get`, `http::send`, …                             |
| `net-listen`  | `net::listen`, `http::serve`                                             |
| `process`     | `process::run`, `process::output`, `process::with_child`                 |
| `env`         | `env::get`                                                               |
| `foreign`     | an `@external` function or a `[native]` table                            |

`cheby doc file::open` ends with the line `capability: file-read`. A function that works on a
handle, such as `file::read_line`, needs none, and neither do the standard streams, the clock,
randomness, `env::args` and `process::exit`. Names inside `test` blocks and doc examples need
none either, and a lone file and the REPL have every capability. Declare only what the code names:
a capability that nothing uses is a warning. A dependency fetched from git declares its own set,
and the root package grants it in `[grants]`, keyed by the dependency's URL. Until the grant
covers that set, every build fails with an error that gives the line to add; a dependency in a
directory needs no grant.

An `@external(native, "<name>")` function calls the C library's function of that name. Cheby
supports glibc 2.36 and later on Linux, and a C function newer than that makes the program stop at
start on an older glibc. Use `std` when it has the function.

## Debuggers

```sh
cheby build --debug-info                  # with the parameters, the locals and their types
cheby debugger-script lldb                # the script for a debugger that did not find it
```

With `--debug-info`, `gdb`, `lldb` and the debuggers for Windows show values as `{value:?}` does.
`gdb` and `lldb` say at the first start how to trust the script that the executable brings.

`cdb` and WinDbg refuse a breakpoint on most lines, as a line has code in more than one place. Type
this before the first one, in every session:

```text
dx @$debuggerRootNamespace.Debugger.Settings.EngineInitialization.ResolveAmbiguousBreakpoints = true
bp `shapes!main.cheby:12`
```

`dx -r2 items` then prints a list or a record with what it holds.

## The JavaScript target

A package builds for native code and for JavaScript: Node 24 and later, Bun and browsers.

```sh
cheby run --target js                     # run `main` on Node
cheby run --target js --host bun          # on Bun; `cheby test` takes both flags too
cheby test --target js                    # the `test` blocks on Node
cheby build --target js                   # the directory build/js/<package>/, started by main.mjs
cheby build --target js --bundle          # one file, build/js/<package>.mjs
cheby build --target js --bundle --minify --release
```

With `targets = ["js"]` in `cheby.toml`, `js` is the default and needs no flag. `cheby check` checks
both targets of a package at once, whatever you build.

Bind a JavaScript function with `@external(js, "<file or module>", "<export>")`. A file is named
relative to the module and ends in `.mjs`, and the package declares `foreign`:

```cheby
//! Counts the ticks of a timer of the host.

import std::channel
import std::io
import std::list

/// Calls `tick` with the numbers from 1 to `times`, one per second. On native the calls come at
/// once.
@external(js, "./timer.mjs", "everySecond")
fn every_second(times: Int, tick: fn(Int) -> Nil) -> Nil {
  list::each(list::range(1, times + 1), tick)
}

/// The body of the page at `url`. `fetchText` returns a `Promise`, for which this fiber waits.
@target(js)
@external(js, "./page.mjs", "fetchText")
@async
pub fn fetch_text(url: String) -> String

fn main() {
  let (tx, rx) = channel::new::<Int>(3)
  every_second(3, fn(n) {
    let _ = channel::send(tx, n)
    Nil
  })
  // The calls come while `main` waits here. When `main` returns, the program ends.
  let got = [channel::receive(rx), channel::receive(rx), channel::receive(rx)]
  io::println("{got:?}")
}
```

```js
// src/timer.mjs
export const everySecond = (times, tick) => {
  let n = 0;
  const timer = setInterval(() => {
    n += 1;
    tick(n);
    if (n === times) clearInterval(timer);
  }, 1000);
};
```

```js
// src/page.mjs
export const fetchText = async (url) => (await fetch(url)).text();
```

- The body of an `@external(js, …)` function is its code on native. Without one, mark the function
  and what calls it `@target(js)`, or name only `js` in the package's `targets`.
- `Int`, `Float`, `Bool` and `String` are plain JavaScript values, `I64` and `U64` are `BigInt`, and
  `Nil` is `undefined`. Lists, `Option` and `Result` go through helpers:
  `import { listNew, some, none, ok, err } from "cheby:ffi"`. A build writes their types to
  `runtime-js/ffi.d.mts`. Leave every other Cheby value alone.
- Nothing checks what the JavaScript function returns, so its result must fit the signature. What it
  throws, or a rejected `Promise`, becomes a panic. Return a `Result` for an expected failure.
- `@async` is for a function that returns a `Promise`. The call looks like any other in Cheby.
- A Cheby function that JavaScript calls runs in a fiber of its own, and the caller gets
  `undefined`. Pass what it finds through a channel.
- The program ends when `main` returns, also while timers and listeners are alive. A program that
  lives on events keeps `main` waiting, for example in `channel::receive`.
- JavaScript cannot import a Cheby function. It can import `run` from a build's `program.mjs` or
  from a bundle, which starts `main` and gives a `Promise` of the exit status. Its types are in the
  `.d.mts` file beside it.

What differs from native: an `Int` outside `-(2^53 - 1)` to `2^53 - 1` is the panic
`integer overflow`, so use `I64`, `U64` or `std::bigint` for larger numbers. Fibers share one
thread, so a long computation holds up the others. The order of a `Map` or a `Set` is another one. A
browser has no files, sockets or processes: their functions return an error for which
`io::is_unsupported` is `True`.

## Habits and their Cheby forms

| Habit                            | Cheby                                                     |
| -------------------------------- | --------------------------------------------------------- |
| `if c { a } else { b }`          | `case c { … }` with the arms `True => a` and `False => b` |
| `for x in xs { … }`              | `list::each(xs, fn(x) { … })`, or recursion               |
| `xs.len()`, `xs.map(f)`          | `list::length(xs)`, `list::map(xs, f)`                    |
| `let mut n = 0; n += 1`          | a new name, or a parameter of a recursive `fn`            |
| `value?`                         | `use x <- result::try(value)`                             |
| `null`, `nil`                    | `None` of `Option`, or `Nil`                              |
| `true`, `false`                  | `True`, `False`                                           |
| `x as Float`                     | a function, such as `float::from_int(x)`                  |
| `match x { a -> b }`             | `case x { a => b }`                                       |
| `println!("{}", x)`              | `io::println("{x}")` after `import std::io`               |
| `x if x > 3 =>` in an arm        | `x when x > 3 =>`                                         |
| `True => 1,` before the next arm | `True => 1`, then the next arm on its own line            |
| `panic!("m")`, `panic("m")`      | `panic as "m"`                                            |
| `Map<String, Int>`               | `map::Map<String, Int>` after `import std::map`           |
| `impl Show for Book { … }`       | `fn show(book: Book) -> String` in the module of `Book`   |
| `assert!(n > 0)` on a parameter  | `requires n > 0`, on a line after the signature           |
| `join_all` over many file reads  | `fiber::map(paths, 16, f)`, as each read holds a thread   |
