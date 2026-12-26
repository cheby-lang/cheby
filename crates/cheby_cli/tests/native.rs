//! A package's native code (D-940 to D-944) through the `cheby` binary: a
//! package with one C function runs the same under `cheby run`, `cheby
//! test`, the REPL and as an executable; two builds from two package paths
//! under one basename are identical (D-934, D-942); `cheby check` compiles
//! no C (D-532, D-941); the tool errors of a failed compile and of a
//! missing `cc` (plan §7 Q6 (4)).
//!
//! The tests that build executables link against the runtime archive next
//! to `cheby` (`cargo build -p cheby_rt_exe` first, D-929). Every `cheby`
//! gets a fresh `CHEBY_CACHE` of its own (D-1128), and every build writes
//! with `-o` into a temporary directory.

#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// The package's manifest: native only, one C source.
const MANIFEST: &str = "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                        [native]\nsources = [\"src/twice.c\"]\n";

/// A C function that uses no `cheby.h` function.
const TWICE_C: &str = "#include <stdint.h>\n#include <cheby.h>\n\n\
                       int64_t app_twice(int64_t n) { return n * 2; }\n";

/// The module that binds the C function.
const DOUBLING: &str = "//! Doubling in C.\n\n\
                        /// Twice `n`, computed by the package's C code.\n\
                        @external(native, \"app_twice\")\npub fn twice(n: Int) -> Int\n";

/// The package's root module: `main` and a test call the C function.
const MAIN: &str = "//! Doubles a number in C.\n\nimport std::io\n\nimport app::doubling\n\n\
                    fn main() {\n  let n = doubling::twice(21)\n  io::println(\"twice: {n}\")\n}\n\n\
                    test \"twice doubles\" {\n  assert doubling::twice(21) == 42\n}\n";

/// Writes the package `files` into `dir/name`.
fn package(dir: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = dir.join(name);
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

/// The doubling package in `dir/name`.
fn twice_package(dir: &Path, name: &str) -> PathBuf {
    package(
        dir,
        name,
        &[
            ("cheby.toml", MANIFEST),
            ("src/twice.c", TWICE_C),
            ("src/doubling.cheby", DOUBLING),
            ("src/main.cheby", MAIN),
        ],
    )
}

/// A fresh build cache (D-1128).
fn fresh_cache() -> HarnessCache {
    HarnessCache::create_with("cli-native", None).unwrap()
}

/// `cheby <args>` in `dir` with a fresh cache, the extra environment `env`
/// and standard input `stdin`.
fn cheby(dir: &Path, args: &[&str], env: &[(&str, &str)], stdin: Option<&[u8]>) -> RunOutput {
    let cache = fresh_cache();
    let mut cmd = Command::new(CHEBY);
    cmd.args(args).current_dir(dir).env("NO_COLOR", "1");
    cache.apply(&mut cmd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    process::run(cmd, stdin, TIMEOUT).unwrap()
}

/// D-941: the C function runs under `cheby run`, `cheby test` and the REPL,
/// each loading the package's shared library.
#[test]
fn native_pkg_runs_under_run_test_and_the_repl() {
    let tmp = FreshDir::create("cheby-native-jit").unwrap();
    let root = twice_package(tmp.path(), "app");
    let run = cheby(&root, &["run"], &[], None);
    assert_eq!(run.stderr, "");
    assert_eq!(run.stdout, "twice: 42\n");
    assert_eq!(run.status, Some(0));
    let test = cheby(&root, &["test"], &[], None);
    assert_eq!(test.status, Some(0), "{}{}", test.stdout, test.stderr);
    assert!(test.stdout.contains("twice doubles"), "{}", test.stdout);
    let repl = cheby(
        &root,
        &["--color=never", "repl"],
        &[],
        Some(b"import app::doubling\ndoubling::twice(21)\n"),
    );
    assert_eq!(repl.status, Some(0), "{}{}", repl.stdout, repl.stderr);
    assert!(repl.stdout.contains("42 : Int"), "{}", repl.stdout);
    // Nothing is written into the package.
    assert!(!root.join("build").exists());
}

/// D-940, D-942, D-934: the executable links the same C object and prints
/// what `cheby run` prints; two builds from two package paths under one
/// basename are byte for byte identical.
#[test]
fn native_pkg_executable() {
    let tmp = FreshDir::create("cheby-native-exe").unwrap();
    let first = twice_package(&tmp.path().join("one"), "app");
    let second = twice_package(&tmp.path().join("two/longer"), "app");
    let mut exes = Vec::new();
    for (root, dir) in [(&first, "exe-a"), (&second, "exe-b")] {
        let exe = tmp.path().join(dir).join("app");
        let build = cheby(root, &["build", "-o", exe.to_str().unwrap()], &[], None);
        assert_eq!(build.status, Some(0), "{}", build.stderr);
        assert_eq!(build.stdout, "");
        let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
        assert_eq!(ran.stdout, "twice: 42\n");
        assert_eq!(ran.status, Some(0));
        exes.push(std::fs::read(&exe).unwrap());
    }
    assert!(exes[0] == exes[1], "the two executables differ");
}

/// D-941: a package that names only `libraries` gets a library with the
/// forwarder alone, linked with them: libm's `cbrt` under `cheby run` and
/// in an executable.
#[test]
fn native_pkg_libraries_only() {
    let tmp = FreshDir::create("cheby-native-libs").unwrap();
    let root = package(
        tmp.path(),
        "cube",
        &[
            (
                "cheby.toml",
                "name = \"cube\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                 [native]\nlibraries = [\"m\"]\n",
            ),
            (
                "src/main.cheby",
                "//! A cube root from libm.\n\nimport std::io\n\n\
                 @external(native, \"cbrt\")\nfn cube_root(x: Float) -> Float\n\n\
                 fn main() {\n  let root = cube_root(27.0)\n  \
                 let close = root > 2.999 && root < 3.001\n  \
                 io::println(\"close: {close}\")\n}\n",
            ),
        ],
    );
    let run = cheby(&root, &["run"], &[], None);
    assert_eq!(run.stderr, "");
    assert_eq!(run.stdout, "close: True\n");
    let exe = tmp.path().join("exe").join("cube");
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "close: True\n");
}

/// D-943: one package with a reached and an unreached missing symbol gives
/// byte-identical output under `cheby run` and `cheby build`: E0053 for the
/// reached one only, decided before anything runs or links, the symbol its
/// C code defines found in its shared library.
#[test]
fn native_pkg_missing_symbols_same_under_run_and_build() {
    let tmp = FreshDir::create("cheby-native-missing").unwrap();
    let root = package(
        tmp.path(),
        "app",
        &[
            (
                "cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                 [native]\nsources = [\"src/present.c\"]\n",
            ),
            (
                "src/present.c",
                "#include <stdint.h>\n\nint64_t app_present(void) { return 7; }\n",
            ),
            (
                "src/main.cheby",
                "//! Missing symbols.\n\nimport std::io\n\n\
                 @external(native, \"app_present\")\nfn present() -> Int\n\n\
                 @external(native, \"app_missing_reached\")\nfn missing() -> Int\n\n\
                 @external(native, \"app_missing_unreached\")\npub fn unused() -> Int\n\n\
                 fn main() {\n  let a = present()\n  let b = missing()\n  \
                 io::println(\"{a} {b}\")\n}\n",
            ),
        ],
    );
    let run = cheby(&root, &["run"], &[], None);
    let exe = tmp.path().join("exe").join("app");
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert!(
        run.stderr
            .starts_with("error[E0053]: the native symbol `app_missing_reached` is not defined"),
        "{}",
        run.stderr
    );
    assert!(
        !run.stderr.contains("app_missing_unreached"),
        "{}",
        run.stderr
    );
    assert_eq!(build.stderr, run.stderr);
    assert_eq!((build.stdout.as_str(), run.stdout.as_str()), ("", ""));
    assert_eq!((build.status, run.status), (Some(1), Some(1)));
    assert!(!exe.exists());
}

/// D-532, D-941: `cheby check` validates the table and compiles nothing,
/// so a C source that does not compile passes it; `cheby run` compiles it
/// and reports the failure as a tool error that names the source, with the
/// compiler's output (D-942, plan §7 Q6 (4)).
#[test]
fn native_cc_check_compiles_nothing() {
    let tmp = FreshDir::create("cheby-native-check").unwrap();
    let root = package(
        tmp.path(),
        "app",
        &[
            ("cheby.toml", MANIFEST),
            ("src/twice.c", "int64_t app_twice( {\n"),
            ("src/doubling.cheby", DOUBLING),
            ("src/main.cheby", MAIN),
        ],
    );
    let check = cheby(&root, &["check"], &[], None);
    assert_eq!(check.stderr, "");
    assert_eq!(check.status, Some(0));
    let run = cheby(&root, &["run"], &[], None);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr
            .starts_with("error: compiling `src/twice.c` with `")
            && run.stderr.contains("` failed (")
            && run.stderr.contains("twice.c"),
        "{}",
        run.stderr
    );
    assert_eq!(run.status, Some(1));
}

/// Plan §7 Q6 (4): without `cc` in `PATH`, `cheby run` stops with a tool
/// error before anything runs.
#[test]
fn native_cc_missing_cc_is_a_tool_error() {
    let tmp = FreshDir::create("cheby-native-no-cc").unwrap();
    let root = twice_package(tmp.path(), "app");
    let empty = tmp.path().join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let run = cheby(&root, &["run"], &[("PATH", empty.to_str().unwrap())], None);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr.starts_with(if cfg!(windows) {
            "error: `[native]` needs a C compiler, but neither `clang-cl` nor `cl` could be run from \
             PATH: "
        } else {
            "error: `[native]` needs a C compiler, but `cc` could not be run from PATH: "
        }),
        "{}",
        run.stderr
    );
    assert_eq!(run.status, Some(1));
}

/// C code that builds and reads Cheby values through `cheby.h` (D-945,
/// D-187): strings (invalid UTF-8 replaced, D-311), lists, options,
/// results, and one write through the runtime's stream (D-951).
const VALUES_C: &str = r#"#include <cheby.h>

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

cheby_value *app_greet(cheby_value *name) {
    size_t len = 0;
    const char *bytes = cheby_ffi_string_bytes(name, &len);
    char *text = malloc(len + 7);
    if (text == NULL) {
        return NULL;
    }
    memcpy(text, "hello, ", 7);
    memcpy(text + 7, bytes, len);
    cheby_value *out = cheby_ffi_string_new(text, len + 7);
    free(text);
    return out;
}

cheby_value *app_numbers(int64_t n) {
    cheby_value *items[16];
    size_t count = n < 0 ? 0 : n > 16 ? 16 : (size_t)n;
    for (size_t i = 0; i < count; i++) {
        items[i] = cheby_ffi_int_new((int64_t)i + 1);
    }
    return cheby_ffi_list_new(items, count);
}

cheby_value *app_first(cheby_value *items) {
    if (cheby_ffi_list_length(items) == 0) {
        return cheby_ffi_none();
    }
    return cheby_ffi_some(cheby_ffi_dup(cheby_ffi_list_get(items, 0)));
}

cheby_value *app_parse(cheby_value *text) {
    size_t len = 0;
    const char *bytes = cheby_ffi_string_bytes(text, &len);
    int64_t n = 0;
    for (size_t i = 0; i < len; i++) {
        if (bytes[i] < '0' || bytes[i] > '9') {
            static const char message[] = "not a number";
            return cheby_ffi_err(cheby_ffi_string_new(message, sizeof message - 1));
        }
        n = n * 10 + (bytes[i] - '0');
    }
    return cheby_ffi_ok(cheby_ffi_int_new(n));
}

cheby_value *app_invalid(void) {
    return cheby_ffi_string_new("a\xff" "b", 3);
}

void app_say(cheby_value *line) {
    size_t len = 0;
    const char *bytes = cheby_ffi_string_bytes(line, &len);
    cheby_ffi_write_stdout(bytes, len);
}
"#;

/// The module that binds [`VALUES_C`]: `main` prints what C builds, and C's
/// output comes between two `io::println` lines, also in a test.
const VALUES_MAIN: &str = r#"//! Cheby values built and read by C code.

import std::io

@external(native, "app_greet")
fn greet(name: String) -> String

@external(native, "app_numbers")
fn numbers(n: Int) -> List<Int>

@external(native, "app_first")
fn first(items: List<String>) -> Option<String>

@external(native, "app_parse")
fn parse(text: String) -> Result<Int, String>

@external(native, "app_invalid")
fn invalid() -> String

@external(native, "app_say")
fn say(line: String)

fn main() {
  let hello = greet("C")
  io::println(hello)
  let listed = numbers(3)
  io::println("{listed:?}")
  let some = first(["a", "b"])
  let none = first([])
  io::println("{some:?} {none:?}")
  let good = parse("42")
  let bad = parse("4x")
  io::println("{good:?} {bad:?}")
  let replaced = invalid()
  io::println(replaced)
  io::println("one")
  say("two\n")
  io::println("three")
}

test "C output is captured in order" {
  io::println("one")
  say("two\n")
  io::println("three")
  assert False
}
"#;

/// What [`VALUES_MAIN`]'s `main` prints.
const VALUES_OUT: &str = "hello, C\n[1, 2, 3]\nSome(\"a\") None\nOk(42) Err(\"not a number\")\n\
                          a\u{fffd}b\none\ntwo\nthree\n";

/// The values package in `dir/app`.
fn values_package(dir: &Path) -> PathBuf {
    package(
        dir,
        "app",
        &[
            (
                "cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                 [native]\nsources = [\"src/values.c\"]\n",
            ),
            ("src/values.c", VALUES_C),
            ("src/main.cheby", VALUES_MAIN),
        ],
    )
}

/// D-945, D-187, D-311: C code builds and reads strings, lists, options
/// and results through `cheby.h`'s functions, the same under `cheby run`
/// (through the forwarder's table, D-941) and in an executable (the
/// runtime archive's definitions), and nothing leaks (the debug leak
/// check, D-710).
#[test]
fn native_ffi_values_round_trip() {
    let tmp = FreshDir::create("cheby-native-ffi-values").unwrap();
    let root = values_package(tmp.path());
    let run = cheby(&root, &["run"], &[], None);
    assert_eq!(run.stderr, "");
    assert_eq!(run.stdout, VALUES_OUT);
    assert_eq!(run.status, Some(0));
    let exe = tmp.path().join("exe").join("app");
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stderr, "");
    assert_eq!(ran.stdout, VALUES_OUT);
    assert_eq!(ran.status, Some(0));
}

/// D-951, D-684: `cheby_ffi_write_stdout` writes once through the
/// runtime's stream, in order with `io::println` under `cheby run`, in an
/// executable, and inside `cheby test`'s capture of the test that wrote it.
#[test]
fn native_ffi_output_order() {
    let tmp = FreshDir::create("cheby-native-ffi-order").unwrap();
    let root = values_package(tmp.path());
    let run = cheby(&root, &["run"], &[], None);
    assert!(run.stdout.ends_with("one\ntwo\nthree\n"), "{}", run.stdout);
    let exe = tmp.path().join("exe").join("app");
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert!(ran.stdout.ends_with("one\ntwo\nthree\n"), "{}", ran.stdout);
    let test = cheby(&root, &["test"], &[], None);
    assert_eq!(test.status, Some(1), "{}{}", test.stdout, test.stderr);
    let all = format!("{}{}", test.stdout, test.stderr);
    assert!(all.contains("one\ntwo\nthree\n"), "{all}");
}

/// `@blocking` C functions of a package (D-950, §12.7): one builds a
/// `String` with `cheby_ffi_string_new` on a pool thread, and one makes a
/// value of an external type there, whose drop function writes a line.
const BLOCKING_C: &str = r#"#include <cheby.h>

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

cheby_value *app_greet(cheby_value *name) {
    static const char hello[] = "hello from the pool, ";
    size_t len = 0;
    const char *bytes = cheby_ffi_string_bytes(name, &len);
    char *text = malloc(sizeof hello - 1 + len);
    if (text == NULL) {
        return NULL;
    }
    memcpy(text, hello, sizeof hello - 1);
    memcpy(text + sizeof hello - 1, bytes, len);
    cheby_value *out = cheby_ffi_string_new(text, sizeof hello - 1 + len);
    free(text);
    return out;
}

typedef struct {
    int64_t n;
} counter;

void *app_counter_open(int64_t n) {
    counter *c = malloc(sizeof *c);
    if (c != NULL) {
        c->n = n;
    }
    return c;
}

int64_t app_counter_get(void *c) {
    return ((counter *)c)->n;
}

void app_counter_close(void *c) {
    free(c);
    cheby_ffi_write_stdout("closed\n", 7);
}
"#;

/// The module that binds [`BLOCKING_C`].
const BLOCKING_POOL: &str = r#"//! Foreign functions that run on the blocking pool.

/// A counter kept by C code.
@external(native, "app_counter_close")
pub type Counter

/// Greets `name` with a `String` built on a pool thread.
@external(native, "app_greet")
@blocking
pub fn greet(name: String) -> String

/// A new counter at `n`, made on a pool thread.
@external(native, "app_counter_open")
@blocking
pub fn open_counter(n: Int) -> Counter

/// The counter's value.
@external(native, "app_counter_get")
pub fn count(counter: Counter) -> Int
"#;

/// The root module: prints what the pool built.
const BLOCKING_MAIN: &str = r#"//! Prints values that C code built on the blocking pool.

import std::io

import app::pool

fn main() {
  io::println(pool::greet("Ada"))
  let counter = pool::open_counter(41)
  let n = pool::count(counter) + 1
  io::println("count: {n}")
}
"#;

/// What [`BLOCKING_MAIN`] prints: the drop function runs on the fiber when
/// the counter's last use is over (D-171), before the count is printed.
const BLOCKING_OUT: &str = "hello from the pool, Ada\nclosed\ncount: 42\n";

/// The blocking package in `dir/app`.
fn blocking_package(dir: &Path) -> PathBuf {
    package(
        dir,
        "app",
        &[
            (
                "cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                 [native]\nsources = [\"src/pool.c\"]\n",
            ),
            ("src/pool.c", BLOCKING_C),
            ("src/pool.cheby", BLOCKING_POOL),
            ("src/main.cheby", BLOCKING_MAIN),
        ],
    )
}

/// D-950, D-683, D-818: a package's `@blocking` C function runs on the
/// pool through its `cb$blk$` shim and builds a `String` there, charged to
/// the calling fiber's domain (the debug leak check, D-710, passes), and
/// a value of an external type made on the pool is wrapped and dropped on
/// the fiber; the same under `cheby run` and in an executable.
#[test]
fn native_blocking_builds_values_on_the_pool() {
    let tmp = FreshDir::create("cheby-native-blocking").unwrap();
    let root = blocking_package(tmp.path());
    let run = cheby(&root, &["run"], &[], None);
    assert_eq!(run.stderr, "");
    assert_eq!(run.stdout, BLOCKING_OUT);
    assert_eq!(run.status, Some(0));
    let exe = tmp.path().join("exe").join("app");
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stderr, "");
    assert_eq!(ran.stdout, BLOCKING_OUT);
    assert_eq!(ran.status, Some(0));
}

/// D-948, D-964: E0079 is a front-end error, so its module is never
/// cached: a second `cheby check` on the same cache reports it again from
/// source.
#[test]
fn native_ext_result_is_reported_again_on_a_warm_cache() {
    let tmp = FreshDir::create("cheby-native-e0079").unwrap();
    let root = package(
        tmp.path(),
        "app",
        &[
            (
                "cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n",
            ),
            (
                "src/main.cheby",
                "//! A foreign result that holds an external type.\n\n\
                 @external(native, \"db_close\")\npub type Db\n\n\
                 @external(native, \"db_open\")\npub fn open(path: String) -> Option<Db>\n\n\
                 fn main() {}\n",
            ),
        ],
    );
    let cache = fresh_cache();
    let check = || {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["check"]).current_dir(&root).env("NO_COLOR", "1");
        cache.apply(&mut cmd);
        process::run(cmd, None, TIMEOUT).unwrap()
    };
    for round in ["cold", "warm"] {
        let out = check();
        assert_eq!(out.status, Some(1), "{round}: {}", out.stderr);
        assert!(
            out.stderr.starts_with(
                "error[E0079]: the native foreign result type `Option<Db>` holds the external \
                 type `Db` below its top level\n"
            ),
            "{round}: {}",
            out.stderr
        );
    }
}

/// D-1288's package: native only, one C source that collects three entries
/// in the section `app_reg`.
const REGISTRY_MANIFEST: &str = "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                                 [native]\nsources = [\"src/registry.c\"]\n";

/// The module that binds the C function.
const REGISTRY: &str = "//! A registry that the package's C code collects in a section.\n\n\
                        /// How many entries the C code finds in its section.\n\
                        @external(native, \"app_entries\")\npub fn entries() -> Int\n";

/// The root module: `main` prints the count, and a test asserts it under
/// `cheby test`.
const REGISTRY_MAIN: &str = "//! Prints how many entries the C registry holds.\n\n\
                             import std::io\n\nimport app::registry\n\n\
                             fn main() {\n  let n = registry::entries()\n  io::println(\"entries: {n}\")\n}\n\n\
                             test \"the registry keeps its three entries under cheby test\" {\n  \
                             assert registry::entries() == 3\n}\n";

/// The C source: three entries with the attributes `attrs` in the section
/// `app_reg`, read only through the linker's weak `__start_app_reg` and
/// `__stop_app_reg` (D-1288, §12.5.4). A dropped section leaves both
/// undefined, so the count is 0.
fn registry_c(attrs: &str) -> String {
    format!(
        "#include <stdint.h>\n\n\
         static const int64_t app_one __attribute__(({attrs}section(\"app_reg\"))) = 1;\n\
         static const int64_t app_two __attribute__(({attrs}section(\"app_reg\"))) = 2;\n\
         static const int64_t app_three __attribute__(({attrs}section(\"app_reg\"))) = 3;\n\n\
         extern const int64_t __start_app_reg[] __attribute__((weak));\n\
         extern const int64_t __stop_app_reg[] __attribute__((weak));\n\n\
         int64_t app_entries(void) {{\n  \
         if (!__start_app_reg || !__stop_app_reg) {{\n    return 0;\n  }}\n  \
         return __stop_app_reg - __start_app_reg;\n}}\n"
    )
}

/// The registry package with the entries' attributes `attrs`: `cheby run`
/// and `cheby test` (the shared library, linked without GC) see all three
/// entries, and the executable that `cheby build` links prints one of
/// `built`.
fn registry_case(attrs: &str, built: &[&str]) {
    let tmp = FreshDir::create("cheby-native-registry").unwrap();
    let c = registry_c(attrs);
    let root = package(
        tmp.path(),
        "app",
        &[
            ("cheby.toml", REGISTRY_MANIFEST),
            ("src/registry.c", c.as_str()),
            ("src/registry.cheby", REGISTRY),
            ("src/main.cheby", REGISTRY_MAIN),
        ],
    );
    let run = cheby(&root, &["run"], &[], None);
    assert_eq!(run.stderr, "");
    assert_eq!(run.stdout, "entries: 3\n");
    assert_eq!(run.status, Some(0));
    let test = cheby(&root, &["test"], &[], None);
    assert_eq!(test.status, Some(0), "{}{}", test.stdout, test.stderr);
    let exe = tmp.path().join("exe").join("app");
    let link = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert_eq!(link.status, Some(0), "{}", link.stderr);
    assert_eq!(link.stdout, "");
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert!(built.contains(&ran.stdout.as_str()), "{:?}", ran.stdout);
    assert_eq!(ran.status, Some(0));
}

/// D-1288, D-1306, §12.5.4: `cheby build` links with `-z start-stop-gc` on
/// Linux, and a section that the package's C code reads only through
/// `__start_` and `__stop_`, with entries marked `used` but not `retain`,
/// may be dropped from the executable or kept: GNU ld 2.40 keeps it when
/// more than one relocation names `__start_`, as aarch64's default GOT
/// access does, and drops it from x86-64 code at `-O2`. The build links and
/// its executable exits 0 either way, and `cheby run` and `cheby test` keep
/// the section.
// @decisions: D-1306
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "ELF's __start_/__stop_ and -z start-stop-gc are Linux's (D-1288)"
)]
fn native_start_stop_section_without_retain_may_be_dropped() {
    registry_case("used, ", &["entries: 0\n", "entries: 3\n"]);
}

/// D-1288, D-1306, §12.5.4: entries marked `__attribute__((retain))` keep
/// their section in the executable that `cheby build` links on Linux, with
/// every linker.
// @decisions: D-1288
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "ELF's __start_/__stop_ and -z start-stop-gc are Linux's (D-1288)"
)]
fn native_start_stop_section_with_retain_is_kept() {
    registry_case("used, retain, ", &["entries: 3\n"]);
}

/// C code that keeps a duplicate of a `Sender` between two `@blocking`
/// calls, as C code reaches a value's last reference (D-187, D-945).
const KEPT_SENDER_C: &str = "#include <stdint.h>
#include <cheby.h>

static cheby_value *kept;

int64_t keep_it(cheby_value *s) {
  kept = cheby_ffi_dup(s);
  return 0;
}

int64_t drop_it(void) {
  cheby_ffi_drop(kept);
  kept = 0;
  return 0;
}
";

/// Hands a `Sender` to C, which releases its last reference in a second
/// `@blocking` call, then receives on the closed channel.
const RELEASED_SENDER_MAIN: &str = r#"//! Releases a `Sender`'s last reference from a `@blocking` call.

import std::channel
import std::io

@external(native, "keep_it")
@blocking
fn keep_it(s: channel::Sender<Int>) -> Int

@external(native, "drop_it")
@blocking
fn drop_it() -> Int

fn hand(s: channel::Sender<Int>) -> Int {
  keep_it(s)
}

fn main() {
  let (tx, rx) = channel::new::<Int>(0)
  let a = hand(tx)
  let b = drop_it()
  let got = channel::receive(rx)
  io::println("{a} {b} {got:?}")
}
"#;

/// [`RELEASED_SENDER_MAIN`] with no release: C code keeps the `Sender`, so
/// the channel stays open and nothing can wake the receiver.
const KEPT_SENDER_MAIN: &str = r#"//! Keeps a `Sender` in C code, so that the receiver never wakes.

import std::channel
import std::io

@external(native, "keep_it")
@blocking
fn keep_it(s: channel::Sender<Int>) -> Int

fn hand(s: channel::Sender<Int>) -> Int {
  keep_it(s)
}

fn main() {
  let (tx, rx) = channel::new::<Int>(0)
  let a = hand(tx)
  let got = channel::receive(rx)
  io::println("{a} {got:?}")
}
"#;

/// A package with [`KEPT_SENDER_C`] and the root module `main` in `dir/app`,
/// run under `cheby run` and as an executable.
fn run_kept_sender(dir: &Path, main: &str) -> [RunOutput; 2] {
    let root = package(
        dir,
        "app",
        &[
            (
                "cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n\
                 [native]\nsources = [\"src/kept.c\"]\n",
            ),
            ("src/kept.c", KEPT_SENDER_C),
            ("src/main.cheby", main),
        ],
    );
    let run = cheby(&root, &["run"], &[], None);
    let exe = dir.join("exe").join("app");
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &[], None);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    [run, ran]
}

/// D-672, D-703, D-950: a `Sender` whose last reference a package's
/// `@blocking` call releases closes its channel, so the receiver reads
/// `Err(Nil)` (`ffi_pool_job_std_handle_on_the_pool_finalizer_thread` reads
/// the thread); the same under `cheby run` and in an executable.
#[test]
fn native_blocking_release_of_a_sender_closes_its_channel() {
    let tmp = FreshDir::create("cheby-native-sender-release").unwrap();
    for ran in run_kept_sender(tmp.path(), RELEASED_SENDER_MAIN) {
        assert_eq!(ran.stderr, "");
        assert_eq!(ran.stdout, "0 0 Err(Nil)\n");
        assert_eq!(ran.status, Some(0));
    }
}

/// The control of the test above: with no release the channel stays open
/// and the program ends in a deadlock, so `Err(Nil)` there comes from the
/// release.
#[test]
fn native_blocking_kept_sender_ends_in_a_deadlock() {
    let tmp = FreshDir::create("cheby-native-sender-kept").unwrap();
    for ran in run_kept_sender(tmp.path(), KEPT_SENDER_MAIN) {
        assert_eq!(ran.stdout, "");
        assert_eq!(ran.status, Some(103), "{}", ran.stderr);
    }
}

/// C functions that show the bits of a float.
const BITS_C: &str = "#include <stdint.h>
#include <string.h>

int64_t app_bits(double x) {
    int64_t bits;
    memcpy(&bits, &x, sizeof bits);
    return bits;
}

int64_t app_bits32(float x) {
    uint32_t bits;
    memcpy(&bits, &x, sizeof bits);
    return bits;
}
";

/// Constants with NaNs: std's, the module's own, and in a list, a record and
/// a constant that reads another. The operands of the module's own have
/// other signs, which hardware may give the result.
const BITS_MAIN: &str = r#"//! Shows the bits of constants.

import std::f32
import std::float
import std::io
import std::list

@external(native, "app_bits")
fn bits(x: Float) -> Int

@external(native, "app_bits32")
fn bits32(x: F32) -> Int

type Reading {
  Reading { value: Float, at: Int },
}

type Small {
  Small { value: F32, at: Int },
}

const own: Float = -(0.0 / 0.0)

const again: Float = own + 1.0

const all: List<Float> = [0.0 / 0.0, float::sqrt(-1.0)]

const reading: Reading = Reading { value: float::infinity - float::infinity, at: 1 }

const zero: F32 = 0.0

const own_small: F32 = zero / zero

const all_small: List<F32> = [-(zero / zero), f32::infinity - f32::infinity]

const small: Small = Small { value: zero / zero, at: 1 }

fn main() {
  let floats = [float::nan, own, again, reading.value, ..all]
  let shown = list::map(floats, bits)
  io::println("{shown:?}")
  let small_floats = [f32::nan, own_small, small.value, ..all_small]
  let small_shown = list::map(small_floats, bits32)
  io::println("{small_shown:?}")
}
"#;

/// A NaN of a constant has the bits 0x7ff8000000000000, and 0x7fc00000 as an
/// `F32`, on every host, under `cheby run` and in an executable, in both
/// profiles (D-3245), in a box and in a record's field (D-3250). Only C code
/// can tell.
// @decisions: D-3245, D-3250
#[test]
fn native_ffi_sees_one_nan_of_constants() {
    let tmp = FreshDir::create("cheby-native-nan").unwrap();
    let manifest = MANIFEST.replace("twice.c", "bits.c");
    let root = package(
        tmp.path(),
        "app",
        &[
            ("cheby.toml", &manifest),
            ("src/bits.c", BITS_C),
            ("src/main.cheby", BITS_MAIN),
        ],
    );
    let nan = 0x7ff8_0000_0000_0000_u64;
    let expected = format!("{:?}\n{:?}\n", [nan; 6], [0x7fc0_0000_u32; 5]);
    for flags in [&[][..], &["--release"]] {
        let run = cheby(&root, &[&["run"], flags].concat(), &[], None);
        assert_eq!(run.stderr, "", "{flags:?}");
        assert_eq!(run.stdout, expected, "{flags:?}");
        let exe = tmp.path().join("exe").join("app");
        let args = [&["build", "-o", exe.to_str().unwrap()], flags].concat();
        let build = cheby(&root, &args, &[], None);
        assert_eq!(build.status, Some(0), "{}", build.stderr);
        let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
        assert_eq!(ran.stdout, expected, "{flags:?}");
    }
}
