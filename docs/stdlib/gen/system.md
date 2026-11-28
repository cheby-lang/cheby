# `std::gen::system`

Generators of the data of [`std::process`](../process.md) and [`std::log`](../log.md), for property tests (D-2016): [`log_level`](#log_level), [`process_status`](#process_status) and [`process_output`](#process_output). The combinators and the generators of the built-in types are in [`std::gen`](../gen.md).

- **Importing it.** A test writes `import std::gen::system`, which binds the name `system` (D-351), beside `import std::gen`, and calls `system::process_status()`. `std::gen` alone does not bring it into scope. The name `system` is then taken for the whole module, so a `let`, a parameter or a pattern binding named `system` is an error, and `import std::gen::system as …` gives the module another name (§5.2.3, D-062).
- **Written in Cheby.** The module has no kernels. It imports `std::gen`, `std::bytes`, `std::list`, `std::log`, `std::process` and `std::string`, and nothing else, so a program that imports it loads those modules and the modules they import, and no other area module's (D-1177, D-2016, D-2018).
- **Constants.** Its functions run in constants, as those of `std::gen` do, so a constant may hold what `gen::sample` returns (D-1977).
- **Status.** Wave 1 of property testing ships it on native with `std::gen`, and it runs on JS unchanged with M4's JS runtime (D-1847, D-2016).

## `std::log`

### `log_level`

```cheby
pub fn log_level() -> gen::Generator<log::Level>
```

Gives a `log::Level`: each of the four levels, equally likely. Shrinking moves toward `Debug`. The other types of `std::log` have no generator (D-1821).

```cheby
test "log_level gives levels that show and parse back" {
  let levels = gen::sample(system::log_level(), 0, 20)
  assert list::all(levels, fn(level) { log::parse(log::show(level)) == Ok(level) })
}
```

## `std::process`

### `process_status`

```cheby
pub fn process_status() -> gen::Generator<process::Status>
```

Gives a `process::Status`: `Exited(code)` with a code from 0 to 255, favoring 0, and now and then `Signaled(number)` with a signal number from 1 to 31. Shrinking moves toward `Exited(0)`. `Interrupt` is an error type and gets no generator (D-1821). `Command` and `Stream` have none, because they describe real programs, and `to_file` holds a file (D-1972).

```cheby
test "process_status gives exit codes from 0 to 255 and signal numbers from 1" {
  let statuses = gen::sample(system::process_status(), 0, 50)
  assert list::all(statuses, fn(status) {
    case status {
      process::Exited(code) => code >= 0 && code <= 255
      process::Signaled(number) => number >= 1
    }
  })
}
```

### `process_output`

```cheby
pub fn process_output() -> gen::Generator<process::Output>
```

Gives a `process::Output`: a status from [`process_status`](#process_status), and short `Bytes` for `stdout` and `stderr`, mostly ASCII text. Shrinking moves toward `Exited(0)` with both streams empty.

```cheby
test "process_output gives outputs" {
  assert list::length(gen::sample(system::process_output(), 0, 20)) == 20
}
```
