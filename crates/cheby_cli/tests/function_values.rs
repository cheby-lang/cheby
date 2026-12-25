//! Every route by which a function value can travel that takes a function with
//! a refined parameter in turn (D-3020 to D-3023).
//!
//! `Hof` stands for `fn(fn(Pos) -> Int) -> Int`, a type that says what the
//! value calls its argument with. [`ROUTES`] is the table: `app::lib` gives
//! such a value a function that halves, and `app` sends the value there. Each
//! route carries six values, three that call the argument with -8 and three
//! that call it with 8, each as a closure, as the name of a function and as
//! the result of a call. Each program is proved in three layouts: with both
//! modules verified, with `app::lib` alone, and with `app::lib` in another
//! package.
//!
//! A false value must not be proved where both modules are verified. In every
//! layout the program that takes one must fail, on native and on JavaScript,
//! in the same way with the proof file and without it. A true value must be
//! proved, but for a route that says that it is not.
//!
//! A machine without Z3 skips the tests; `CI` has it.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

/// One way to `app::lib`.
struct Route {
    name: &'static str,
    /// The items of `app::lib`.
    lib: &'static str,
    /// The items of `app`.
    app: &'static str,
    /// The body of `answer`, in `app`. `VALUE` is the function value, and
    /// `INNER` in either text the type that it is written with.
    answer: &'static str,
    /// Whether the prover proves the route's true values.
    provable: bool,
}

const fn route(
    name: &'static str,
    lib: &'static str,
    app: &'static str,
    answer: &'static str,
) -> Route {
    Route {
        name,
        lib,
        app,
        answer,
        provable: true,
    }
}

/// What the prover does not follow, so that every value on it is reported.
const fn unproved(mut route: Route) -> Route {
    route.provable = false;
    route
}

/// What `app::lib` calls most values with.
const HALVE: &str = "pub fn halve(f: Hof) -> Int {
  f(fn(p: Pos) { half(p) })
}
";

const ROUTES: &[Route] = &[
    route("argument", "", "", "lib::halve(VALUE)"),
    route(
        "result",
        "",
        "fn made() -> Hof {
  VALUE
}
",
        "lib::halve(made())",
    ),
    route(
        "result called here",
        "",
        "fn made() -> Hof {
  VALUE
}
",
        "let f = made()
  f(fn(p: Pos) { lib::half(p) })",
    ),
    route(
        "tail call",
        "",
        "fn inner() -> INNER {
  VALUE
}

fn made() -> Hof {
  inner()
}
",
        "let f = made()
  f(fn(p: Pos) { lib::half(p) })",
    ),
    route(
        "tail call of a local function",
        "",
        "",
        "fn inner() -> INNER {
    VALUE
  }
  fn made() -> Hof {
    inner()
  }
  let f = made()
  f(fn(p: Pos) { lib::half(p) })",
    ),
    route(
        "name",
        "",
        "",
        "let f = VALUE
  lib::halve(f)",
    ),
    route(
        "field",
        "pub exposed type Held {
  run: Hof,
}

pub fn held(h: Held) -> Int {
  (h.run)(fn(p: Pos) { half(p) })
}
",
        "",
        "lib::held(lib::Held { run: VALUE })",
    ),
    route(
        "record update",
        "pub exposed type Held {
  run: Hof,
  n: Int,
}

pub fn held(h: Held) -> Int {
  (h.run)(fn(p: Pos) { half(p) })
}
",
        "",
        "let h = lib::Held { run: fn(k) { k(8) }, n: 1 }
  lib::held(lib::Held { ..h, run: VALUE })",
    ),
    route(
        "field of a type parameter",
        "pub exposed type Box<A> {
  item: A,
}

pub fn held(h: Box<Hof>) -> Int {
  (h.item)(fn(p: Pos) { half(p) })
}
",
        "",
        "lib::held(lib::Box { item: VALUE })",
    ),
    route(
        "tuple",
        "pub fn first(t: (Hof, Int)) -> Int {
  let (f, _) = t
  f(fn(p: Pos) { half(p) })
}
",
        "",
        "lib::first((VALUE, 1))",
    ),
    route(
        "list",
        "pub fn each(fs: List<Hof>) -> Int {
  case fs {
    [f, ..] => f(fn(p: Pos) { half(p) })
    [] => 0
  }
}
",
        "",
        "lib::each([VALUE])",
    ),
    route(
        "option",
        "pub fn some(f: Option<Hof>) -> Int {
  case f {
    Some(g) => g(fn(p: Pos) { half(p) })
    None => 0
  }
}
",
        "",
        "lib::some(Some(VALUE))",
    ),
    route(
        "capture",
        "pub fn later(f: Hof) -> Int {
  let g = fn() { f(fn(p: Pos) { half(p) }) }
  g()
}
",
        "",
        "lib::later(VALUE)",
    ),
    route(
        "capture in the caller",
        "",
        "",
        "let f = VALUE
  let g = fn() { lib::halve(f) }
  g()",
    ),
    unproved(route(
        "bound",
        "pub interface Runner {
  fn run(x: Self, f: INNER) -> Int
}

pub exposed type A {
  A,
}

pub fn run(x: A, f: Hof) -> Int {
  let _ = x
  f(fn(p: Pos) { half(p) })
}
",
        "fn use_it<T: Runner>(x: T) -> Int {
  Runner::run(x, VALUE)
}
",
        "use_it(lib::A)",
    )),
    unproved(route(
        "dyn",
        "pub interface Runner {
  fn run(x: Self, f: INNER) -> Int
}

pub exposed type A {
  A,
}

pub fn run(x: A, f: Hof) -> Int {
  let _ = x
  f(fn(p: Pos) { half(p) })
}
",
        "fn use_it(x: dyn Runner) -> Int {
  Runner::run(x, VALUE)
}
",
        "use_it(lib::A)",
    )),
    route(
        "foreign call",
        "",
        "@external(js, \"./same.mjs\", \"same\")
fn same(fs: List<INNER>) -> List<Hof> {
  fs
}
",
        "case same([VALUE]) {
    [f, ..] => f(fn(p: Pos) { lib::half(p) })
    [] => 0
  }",
    ),
    // What a type parameter's value is called with is not followed, so the
    // closure that halves is reported (D-2546).
    unproved(route(
        "type parameter",
        "",
        "fn call<A, B>(f: fn(A) -> B, x: A) -> B {
  f(x)
}
",
        "call(VALUE, fn(p: Pos) { lib::half(p) })",
    )),
    route(
        "type parameter that hands it on",
        "",
        "fn same<A>(x: A) -> A {
  x
}
",
        "lib::halve(same(VALUE))",
    ),
    route(
        "type parameter of the callee",
        "",
        "fn call<A, B>(f: fn(A) -> B, x: A) -> B {
  f(x)
}
",
        "call(lib::halve, VALUE)",
    ),
    route(
        "function of std",
        "",
        "",
        "option::unwrap_or(option::map(Some(VALUE), lib::halve), 0)",
    ),
    route(
        "elements of a list",
        "",
        "",
        "case list::map([VALUE], lib::halve) {
    [n, ..] => n
    [] => 0
  }",
    ),
    route(
        "one level deeper",
        "pub fn deep(f: fn(fn(Hof) -> Int) -> Int) -> Int {
  f(fn(g: Hof) { g(fn(p: Pos) { half(p) }) })
}
",
        "",
        "lib::deep(fn(t) { t(VALUE) })",
    ),
    route(
        "a function that takes it",
        "",
        "fn call(g: fn(INNER) -> Int) -> Int {
  g(VALUE)
}
",
        "call(lib::halve)",
    ),
    route(
        "beside a parameter of an unknown type",
        "pub fn both<A>(f: fn(Hof, A) -> Int, g: INNER, x: A) -> Int {
  f(g, x)
}

pub fn half_with(f: Hof, x: Int) -> Int {
  f(fn(p: Pos) { half(p) }) + x
}
",
        "",
        "lib::both(lib::half_with, VALUE, 0)",
    ),
];

/// The function values, as an expression of `app`.
const FALSE: [&str; 3] = ["fn(k) { k(-8) }", "wrong", "wrong_value()"];
const TRUE: [&str; 3] = ["fn(k: fn(Pos) -> Int) { k(8) }", "right", "right_value()"];

/// Where `app::lib` is, and what is verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Both,
    Lib,
    Package,
}

fn cheby(root: &Path, cache: &Path, args: &[&str], z3: Option<&str>) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    process::clear_inherited(&mut cmd);
    cmd.arg("--color=never")
        .args(args)
        .current_dir(root)
        .env(CACHE_ENV, cache)
        .env_remove("CHEBY_Z3");
    if let Some(z3) = z3 {
        cmd.env("CHEBY_Z3", z3);
    }
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// Writes a package with the modules `sources`.
fn package(at: &Path, manifest: &str, sources: &[(&str, &str)]) {
    let src = at.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(at.join("cheby.toml"), manifest).unwrap();
    for (name, text) in sources {
        std::fs::write(src.join(name), text).unwrap();
    }
}

/// Writes the packages of `route` with `value` under `root`, and gives the
/// directory of the package that `cheby verify` proves.
fn write(root: &Path, route: &Route, value: &str, right: bool, layout: Layout) -> String {
    let hof = "fn(fn(Pos) -> Int) -> Int";
    let inner = if right {
        hof
    } else {
        "fn(fn(Int) -> Int) -> Int"
    };
    let fill = |text: &str| {
        text.replace("VALUE", value)
            .replace("INNER", inner)
            .replace("Hof", hof)
    };
    let lib = fill(&format!(
        "//! Calls function values.

/// At least zero.
pub type Pos = Int where p => p >= 0

/// Half of `n`.
pub fn half(n: Int) -> Int
  requires n >= 0
{{
  n / 2
}}

{HALVE}
{}",
        route.lib
    ));
    let module = if layout == Layout::Package {
        "lib"
    } else {
        "app::lib"
    };
    let runner = if route.lib.contains("interface Runner") {
        "::{Pos, Runner}"
    } else {
        "::{Pos}"
    };
    let app = fill(&format!(
        "//! Sends a function value to `{module}`.

import std::io
import std::list
import std::option

import {module}
import {module}{runner}

fn wrong(k: fn(Int) -> Int) -> Int {{
  k(-8)
}}

fn wrong_value() -> fn(fn(Int) -> Int) -> Int {{
  fn(k) {{ k(-8) }}
}}

fn right(k: fn(Pos) -> Int) -> Int {{
  k(8)
}}

fn right_value() -> Hof {{
  fn(k: fn(Pos) -> Int) {{ k(8) }}
}}

{}
fn answer() -> Int {{
  {}
}}

fn main() {{
  let n = answer()
  io::println(\"{{n}}\")
}}
",
        route.app, route.answer
    ));
    let head = |name: &str| {
        format!("name = \"{name}\"\nversion = \"0.1.0\"\ncapabilities = [\"foreign\"]\n")
    };
    let same = ("same.mjs", "export const same = (f) => f;\n");
    if layout == Layout::Package {
        package(
            &root.join("lib"),
            &format!(
                "{}kind = \"library\"\n\n[verify]\nmodules = [\"lib\"]\n",
                head("lib")
            ),
            &[("main.cheby", &lib)],
        );
        package(
            &root.join("app"),
            &format!(
                "{}\n[dependencies]\nlib = {{ path = \"../lib\" }}\n",
                head("app")
            ),
            &[("main.cheby", &app), same],
        );
        return "lib".to_owned();
    }
    let modules = if layout == Layout::Both {
        "\"app\", \"app::lib\""
    } else {
        "\"app::lib\""
    };
    package(
        &root.join("app"),
        &format!("{}\n[verify]\nmodules = [{modules}]\n", head("app")),
        &[("main.cheby", &app), ("lib.cheby", &lib), same],
    );
    "app".to_owned()
}

/// Proves and runs `route` with `value`, and says what is wrong with it.
fn check(
    z3: &str,
    host: Option<JsHost>,
    cache: &Path,
    route: &Route,
    (value, right): (&str, bool),
    layout: Layout,
) -> Option<String> {
    let dir = FreshDir::create("function-values").unwrap();
    let root = dir.path();
    let proved = root.join(write(root, route, value, right, layout));
    let out = cheby(&proved, cache, &["verify"], Some(z3));
    let report = format!("{}{}", out.stdout, out.stderr);
    let wrong = |what: &str| {
        Some(format!(
            "== {} of `{value}`, {layout:?}: {what}\n{report}",
            route.name
        ))
    };
    if !out.stdout.contains("at the first level") {
        return wrong("the program is not one");
    }
    let expected = i32::from(!(right && route.provable));
    if layout == Layout::Both && out.status != Some(expected) {
        return wrong(if right { "not proved" } else { "proved" });
    }
    let file = proved.join("cheby.proofs");
    let lines = std::fs::read_to_string(&file).ok();
    let mut targets = vec![vec!["run"]];
    if let Some(host) = host {
        targets.push(vec!["run", "--target", "js", "--host", host.name()]);
    }
    for args in targets {
        if let Some(lines) = &lines {
            std::fs::write(&file, lines).unwrap();
        }
        let app = root.join("app");
        let with = cheby(&app, cache, &args, None);
        if lines.is_some() {
            std::fs::remove_file(&file).unwrap();
        }
        let without = cheby(&app, cache, &args, None);
        if (with.status, &with.stdout, &with.stderr)
            != (without.status, &without.stdout, &without.stderr)
        {
            return wrong(&format!(
                "the proofs change what {args:?} does\n{}{}\nwithout them:\n{}{}",
                with.stdout, with.stderr, without.stdout, without.stderr
            ));
        }
        let ends = if right {
            without.status == Some(0) && without.stdout == "4\n"
        } else {
            without.status == Some(101) && without.stderr.contains(">= 0")
        };
        if !ends {
            return wrong(&format!(
                "{args:?} ends otherwise\n{}{}",
                without.stdout, without.stderr
            ));
        }
    }
    None
}

/// Every value on every route in `layout`.
fn table(layout: Layout) {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let host = match JsHost::from_env().unwrap() {
        Ok(host) => Some(host),
        Err(why) => {
            assert!(std::env::var_os("CI").is_none(), "{why}");
            eprintln!("native only: {why}");
            None
        }
    };
    let cache = FreshDir::create("function-values-cache").unwrap();
    let values: Vec<(&str, bool)> = FALSE
        .iter()
        .map(|value| (*value, false))
        .chain(TRUE.iter().map(|value| (*value, true)))
        .collect();
    let wrong: Vec<String> = ROUTES
        .iter()
        .flat_map(|route| values.iter().map(move |value| (route, *value)))
        .filter_map(|(route, value)| check(&z3, host, cache.path(), route, value, layout))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} wrong\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

// @decisions: D-3020, D-3021, D-3022, D-3023
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn both_modules_are_verified() {
    table(Layout::Both);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn one_module_is_verified() {
    table(Layout::Lib);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn a_dependency_is_verified() {
    table(Layout::Package);
}
