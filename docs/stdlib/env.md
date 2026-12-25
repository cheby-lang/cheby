# `std::env`

The program's command-line arguments, environment variables and working directory. `main` takes no parameters, so any module reads them through this module (D-183, §10.10). Tier 1 only reads the environment. It has no function that changes a variable or the working directory.

Only `current_dir` can fail, and it imports `std::io` for its error (D-1440). In the other functions, text from the operating system that is not valid UTF-8 has each invalid sequence replaced with U+FFFD (D-311).

The examples are not `test` blocks where their results depend on how the program was started. They are top-level functions marked _Example_.

### `args`

```cheby
pub fn args() -> List<String>
```

Returns the command-line arguments, in order, without the program name (D-347). A program started with `cheby run -- a b` gets `["a", "b"]`.

- **Cost:** O(n) in the number of arguments. Informative.

_Example_, not a `test` because the arguments depend on how the program was started:

```cheby
fn parse_args(args: List<String>) -> Result<String, String> {
  case args {
    [path] => Ok(path)
    _ => Err("usage: count PATH")
  }
}

fn main() -> Result<Nil, String> {
  use path <- result::try(parse_args(env::args()))
  io::println("counting {path}")
  Ok(Nil)
}
```

### `program_name`

```cheby
pub fn program_name() -> String
```

Returns the name the program was started with, which `args` leaves out (D-347).

- **Cost:** O(n) in the length of the name. Informative.

_Example_, not a `test` because the name depends on how the program was started:

```cheby
fn usage() -> String {
  let name = env::program_name()
  "usage: {name} PATH"
}
```

Under `cheby run` and `cheby test`, `program_name` returns the package's name from `cheby.toml`, so usage messages are the same on every machine. In a REPL session it returns the package's name too, or `repl` outside a package, and `args` returns an empty list (D-612). Otherwise it returns the first argument as the operating system passes it, with invalid UTF-8 replaced (D-311, D-369). On JS the same holds under `cheby run` and `cheby test`. A JS build that a host runs directly returns the path of its entry file as the host gives it on Node and Bun, and the package's name in a browser, where `args` is empty and no variable is set unless `run` was given them ([§12.3.4](../spec/12-targets-and-ffi.md#1234-js-hosts), D-2274).

_Note:_ in the reference implementation, the command that runs entries as the program, `cheby run`, `cheby test` or the REPL, sets the arguments and the name before any of them runs, and a name left empty selects the fallback above (D-578). While `cargo xtask test-std` runs the standard library's tests, `program_name` returns `std_self_test` (D-599). The REPL calls `set_program` with no arguments when the session starts (D-612).

### `get`

```cheby
pub fn get(name: String) -> Option<String>
```

Returns the value of the environment variable `name`. A variable that is set but empty gives `Some("")`, and a variable that is not set gives `None` (D-347). Names are matched as the operating system matches them, so on Windows `get("Path")` finds `PATH`.

- **Capability:** `env`.
- **Fails:** `None` when no variable named `name` is set, including when `name` cannot be a variable's name: when it is empty or contains `=` or U+0000.
- **Cost:** O(n) in the length of the value, plus the lookup. Informative.

```cheby
test "a name that cannot be set gives None" {
  assert env::get("") == None
  assert env::get("A=B") == None
}
```

_Example_, not a `test` because the value depends on the environment:

```cheby
fn port() -> Result<Int, Nil> {
  case env::get("PORT") {
    None => Ok(8080)
    Some(text) => int::parse(text)
  }
}
```

`get` returns `None` for a name no variable can have, such as `""`, `"A=B"` or a name containing U+0000, and never panics (D-370).

### `current_dir`

```cheby
pub fn current_dir() -> Result<String, io::Error>
```

Returns the working directory in the host's own form, such as `C:\Users\me` or `/home/me` (D-1440). Nothing in Cheby changes the working directory. [`filepath::absolute`](filepath.md#absolute) joins a relative path to it, and the functions of `std::filepath` read both separators (D-1433, D-1439).

- **Fails:** `Err` for which `io::is_not_found` holds when the directory was removed, `io::is_permission_denied` when the program may not read it, and `io::is_invalid_data` when it is not valid UTF-8 (D-311). `Err` for every other failure of the operating system.
- **Cost:** O(n) in the length of the path, plus the system call. Informative.

_Example_, not a `test` because the directory depends on where the program was started:

```cheby
fn config_path(relative: String) -> Result<String, io::Error> {
  use dir <- result::try(env::current_dir())
  Ok(filepath::absolute(relative, dir))
}
```

On Node and Bun it is `process.cwd()`. In a browser, which has no working directory, it is `Err` for which [`io::is_unsupported`](io.md#is_unsupported) holds (D-2274).
