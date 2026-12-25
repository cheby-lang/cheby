//! The differential of the prover's models of std (D-2544, D-2545, D-2940).
//!
//! Each modelled function has a case in `std_models/cases.rs`. A case runs the
//! function on native and on JS, and then `cheby verify` reads the model:
//!
//! - it must prove the result that an exact model gives, and at the strict
//!   level it must not prove a call that panicked on its target;
//! - it must never prove that a result or an argument of a closure that a run
//!   showed cannot be. That also finds a model that contradicts itself, since
//!   such a model proves everything.
//!
//! The unit tests of `src/verify/std_models.rs` fail for a model without a case,
//! and for one whose function changed.
//!
//! The host is `node`, or the one that `CHEBY_JS_HOST` names. A machine without
//! it compares the models with native alone, and one without Z3 skips the
//! tests; `CI` has both.
#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::z3::real_z3;

#[path = "std_models/cases.rs"]
mod cases;

use cases::{CALLS, Calls, Case, HELPERS, TYPES, VALUES};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

const IMPORTS: &str = "\
//! The calls of a case.

import std::bigint
import std::bool
import std::bytes
import std::fiber
import std::int
import std::io
import std::list
import std::map
import std::option
import std::result
import std::set
import std::string
";

/// A type for the known results.
const NATURAL: &str = "\ntype Natural = Int where n => n >= 0\n";

/// A target whose results a model must allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Native,
    Js(JsHost),
}

impl Target {
    /// The targets of this machine.
    fn all() -> Vec<Self> {
        let mut out = vec![Self::Native];
        match JsHost::from_env().unwrap() {
            Ok(host) => out.push(Self::Js(host)),
            Err(why) => {
                assert!(std::env::var_os("CI").is_none(), "{why}");
                eprintln!("skipped on JS: {why}");
            }
        }
        out
    }

    /// The keys of `[verify]` for the strict level.
    const fn strict(self) -> &'static str {
        match self {
            Self::Native => "level = \"strict\"\ntarget = \"native\"\n",
            Self::Js(_) => "level = \"strict\"\ntarget = \"js\"\n",
        }
    }

    /// The manifest's `targets`: the package of native alone may write every
    /// 64-bit `Int`.
    const fn manifest(self) -> &'static str {
        match self {
            Self::Native => "targets = [\"native\"]\n",
            Self::Js(_) => "",
        }
    }
}

/// A package `app` with one module, and its build cache.
struct Package {
    dir: FreshDir,
    cache: FreshDir,
}

impl Package {
    /// The package with `table` after its name and version and the main module
    /// `main`.
    fn new(table: &str, main: &str) -> Self {
        let dir = FreshDir::create("std-models").unwrap();
        let cache = FreshDir::create("std-models-cache").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("cheby.toml"),
            format!("name = \"app\"\nversion = \"0.1.0\"\n{table}"),
        )
        .unwrap();
        std::fs::write(dir.path().join("src/main.cheby"), main).unwrap();
        Self { dir, cache }
    }

    fn cheby(&self, args: &[&str], z3: Option<&str>) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        process::clear_inherited(&mut cmd);
        cmd.arg("--color=never")
            .args(args)
            .current_dir(self.dir.path())
            .env("NO_COLOR", "1")
            .env(CACHE_ENV, self.cache.path())
            .env_remove("CHEBY_Z3");
        if let Some(z3) = z3 {
            cmd.env("CHEBY_Z3", z3);
        }
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    /// What the program prints on `target`.
    fn run(&self, target: Target) -> String {
        let flags = match target {
            Target::Native => Vec::new(),
            Target::Js(host) => host.flags().to_vec(),
        };
        let out = self.cheby(&[&["run"], &*flags].concat(), None);
        assert_eq!(out.status, Some(0), "{target:?}:\n{}", out.stderr);
        out.stdout
    }
}

/// What the program `main` prints on `target`.
fn run(main: &str, target: Target) -> String {
    Package::new(target.manifest(), main).run(target)
}

/// What the prover must say of a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    Proved,
    /// Disproved, or not proved.
    Refused,
}

/// A module to verify: functions, each with what the prover must say of it.
struct Claims {
    text: String,
    /// The first line of each function, its last one and its verdict.
    made: Vec<(usize, usize, Expect)>,
    bodies: BTreeSet<String>,
}

impl Claims {
    fn new(imports: &str) -> Self {
        Self {
            text: format!("{IMPORTS}{imports}{NATURAL}\n{HELPERS}"),
            made: Vec::new(),
            bodies: BTreeSet::new(),
        }
    }

    /// A function whose body is `body`, with `before` in front of it. A body
    /// that is there is not added again: both targets show most results.
    fn add(&mut self, before: &str, body: &str, expect: Expect) {
        if before.is_empty() && !self.bodies.insert(body.to_owned()) {
            return;
        }
        let first = self.text.lines().count() + 1;
        let name = self.made.len();
        let body = body.replace('\n', "\n  ");
        write!(
            self.text,
            "\n{before}pub fn claim_{name}() {{\n  {body}\n}}\n"
        )
        .unwrap();
        self.made.push((first, self.text.lines().count(), expect));
    }

    /// Runs the prover for `target` with the keys `table` of `[verify]`, and
    /// gives the functions of which it says something else.
    fn check(mut self, target: Target, table: &str, z3: &str) -> Vec<String> {
        if self.made.is_empty() {
            return Vec::new();
        }
        self.text.push_str("\nfn main() {\n  Nil\n}\n");
        let table = format!(
            "{}\n[verify]\nmodules = [\"app\"]\n{table}",
            target.manifest()
        );
        let out = Package::new(&table, &self.text).cheby(&["verify"], Some(z3));
        // A tool error or a compile error proves nothing and prints nothing.
        assert!(
            out.stdout.contains("proved"),
            "{}\n{}\n{}",
            out.stdout,
            out.stderr,
            self.text
        );
        let errors = errors(&out.stderr);
        let refused: BTreeSet<usize> = errors.iter().flat_map(|part| places(part)).collect();
        let lines: Vec<&str> = self.text.lines().collect();
        self.made
            .iter()
            .filter(|(first, last, expect)| {
                let is_refused = refused.range(first..=last).next().is_some();
                is_refused != (*expect == Expect::Refused)
            })
            .map(|(first, last, expect)| {
                let said: Vec<&str> = errors
                    .iter()
                    .filter(|part| {
                        places(part)
                            .iter()
                            .any(|line| (*first..=*last).contains(line))
                    })
                    .copied()
                    .collect();
                format!(
                    "must be {expect:?} with {table:?}:\n{}\n{}",
                    lines[first - 1..*last].join("\n"),
                    said.join("\n")
                )
            })
            .collect()
    }
}

/// The errors that `stderr` holds.
fn errors(stderr: &str) -> Vec<&str> {
    stderr
        .split("\n\n")
        .filter(|part| part.starts_with("error"))
        .collect()
}

/// The lines that a diagnostic points to.
fn places(diagnostic: &str) -> Vec<usize> {
    diagnostic.lines().filter_map(place).collect()
}

/// The line that a diagnostic's header `┌─ src/main.cheby:12:3` names.
fn place(line: &str) -> Option<usize> {
    let (_, rest) = line.split_once("src/main.cheby:")?;
    rest.split(':').next()?.parse().ok()
}

fn fail_on(wrong: &[String]) {
    assert!(
        wrong.is_empty(),
        "{} of the prover's answers are wrong:\n\n{}",
        wrong.len(),
        wrong.join("\n\n")
    );
}

// Functions of integers.

/// The least and the greatest number of a type of integers on `target`.
fn range(ty: &str, target: Target) -> (i128, i128) {
    let safe = (1_i128 << 53) - 1;
    match (ty, target) {
        ("Int", Target::Native) => (i128::from(i64::MIN), i128::from(i64::MAX)),
        ("Int", Target::Js(_)) => (-safe, safe),
        _ => {
            let width: u32 = ty[1..].parse().unwrap();
            if ty.starts_with('I') {
                (-(1 << (width - 1)), (1 << (width - 1)) - 1)
            } else {
                (0, (1 << width) - 1)
            }
        }
    }
}

/// The numbers of a type that the functions are run on: the ends of its
/// range, zero and both signs. The strict level reads those of `few`.
fn edges(ty: &str, target: Target, few: bool) -> Vec<i128> {
    let (low, high) = range(ty, target);
    let all: &[i128] = if few {
        &[low, -1, 0, 3, high]
    } else {
        &[low, -7, -1, 0, 1, 2, 7, high]
    };
    let set: BTreeSet<i128> = all.iter().copied().filter(|n| *n >= low).collect();
    set.into_iter().collect()
}

/// Every tuple of the edges of `types`, in the order of the program's loops.
fn tuples(types: &[&str], target: Target, few: bool) -> Vec<Vec<i128>> {
    let few = few || types.len() > 2;
    types.iter().fold(vec![Vec::new()], |rows, ty| {
        let edges = edges(ty, target, few);
        rows.iter()
            .flat_map(|row| edges.iter().map(move |n| [&**row, &[*n]].concat()))
            .collect()
    })
}

fn call(path: &str, args: &[i128]) -> String {
    let args: Vec<String> = args.iter().map(i128::to_string).collect();
    format!("{path}({})", args.join(", "))
}

/// The arguments with which a call ran, and its result, `None` for a panic.
type Rows = Vec<(Vec<i128>, Option<String>)>;

/// What the functions return for every tuple of their edges on `target`.
fn observe(functions: &[(String, Vec<&'static str>)], imports: &str, target: Target) -> Vec<Rows> {
    let mut main = format!(
        "{IMPORTS}{imports}
fn show<T>(body: fn() -> T) {{
  case fiber::scope(fn(_) {{ body() }}) {{
    Ok(value) => io::println(\"{{value:?}}\")
    Err(_) => io::println(\"panic\")
  }}
}}
"
    );
    let mut calls = String::new();
    for (i, (path, types)) in functions.iter().enumerate() {
        let names = &["a", "b", "c"][..types.len()];
        let mut body = format!("show(fn() {{ {path}({}) }})", names.join(", "));
        for (name, ty) in names.iter().zip(types).rev() {
            let edges: Vec<String> = edges(ty, target, types.len() > 2)
                .iter()
                .map(i128::to_string)
                .collect();
            body = format!(
                "list::each([{}], fn({name}: {ty}) {{\n{body}\n}})",
                edges.join(", ")
            );
        }
        write!(main, "\nfn run_{i}() {{\n{body}\n}}\n").unwrap();
        writeln!(calls, "  run_{i}()").unwrap();
    }
    write!(main, "\nfn main() {{\n{calls}}}\n").unwrap();
    let out = run(&main, target);
    let mut lines = out.lines();
    let rows = functions
        .iter()
        .map(|(_, types)| {
            tuples(types, target, false)
                .into_iter()
                .map(|args| {
                    let line = lines.next().unwrap();
                    (args, (line != "panic").then(|| line.to_owned()))
                })
                .collect()
        })
        .collect();
    assert_eq!(lines.next(), None);
    rows
}

/// Checks every modelled function of the module of integers `module`.
fn integers(module: &str) {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let functions: Vec<(String, Vec<&'static str>)> = names(module)
        .into_iter()
        .filter_map(
            |name| match cases::case(&format!("std::{module}::{name}")) {
                Some(Case::Integers(types)) => Some((format!("{module}::{name}"), types)),
                Some(Case::Calls) | None => None,
            },
        )
        .collect();
    assert!(functions.len() > 20, "{functions:?}");
    let imports = if module == "int" {
        String::new()
    } else {
        format!("import std::{module}\n")
    };
    let mut wrong = Vec::new();
    // At the first level one proof serves both targets.
    let mut first = Claims::new(&imports);
    for target in Target::all() {
        let mut strict = Claims::new(&imports);
        for ((path, types), rows) in functions.iter().zip(observe(&functions, &imports, target)) {
            let few: BTreeSet<Vec<i128>> = tuples(types, target, true).into_iter().collect();
            // Each division is also a query for its divisor.
            let divides = ["div", "rem", "modulo"]
                .iter()
                .any(|end| path.ends_with(end));
            let returned: Vec<(&[i128], String)> = rows
                .iter()
                .filter(|(args, _)| !divides || few.contains(args))
                .filter_map(|(args, result)| {
                    let result = result.as_ref()?;
                    Some((&**args, format!("{} == {result}", call(path, args))))
                })
                .collect();
            for part in returned.chunks(16) {
                let all: Vec<&str> = part.iter().map(|(_, holds)| holds.as_str()).collect();
                let all = all.join("\n  && ");
                first.add("", &format!("assert {all}"), Expect::Proved);
                first.add("", &format!("assert !({all})"), Expect::Refused);
            }
            // The strict level reads the target's range for `Int` alone.
            let has_int = types.contains(&"Int") || module == "int";
            if matches!(target, Target::Js(_)) && !has_int {
                continue;
            }
            let part: Vec<&str> = returned
                .iter()
                .filter(|(args, _)| few.contains(*args))
                .map(|(_, holds)| holds.as_str())
                .collect();
            for part in part.chunks(16) {
                let all = part.join("\n  && ");
                strict.add("", &format!("assert {all}"), Expect::Proved);
            }
            for (args, _) in rows
                .iter()
                .filter(|(args, result)| result.is_none() && few.contains(args))
            {
                let body = format!("let _ = {}", call(path, args));
                strict.add("", &body, Expect::Refused);
            }
        }
        wrong.extend(strict.check(target, target.strict(), &z3));
    }
    wrong.extend(first.check(Target::Native, "", &z3));
    fail_on(&wrong);
}

/// The names that a module of integers may have: those that `cases::case`
/// answers for and that the module's source declares.
fn names(module: &str) -> Vec<String> {
    let path = format!("{}/../../std/{module}.cheby", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("pub fn "))
        .filter_map(|line| line.split(['(', '<']).next())
        .map(str::to_owned)
        .collect()
}

// Every other function.

/// What a call showed when it ran.
#[derive(Default)]
struct Shown {
    /// The arguments of each `SEEN`, in order.
    seen: Vec<Vec<String>>,
    result: String,
}

/// The parameters of the closure that `SEEN(…)` is in, as they are written.
fn parameters(call: &str) -> &str {
    let (before, _) = call.split_once("SEEN(").unwrap();
    let (_, params) = before.rsplit_once("fn(").unwrap();
    params.split(')').next().unwrap()
}

/// The names in `SEEN(…)` of a call.
fn markers(call: &str) -> Vec<&str> {
    let Some((_, rest)) = call.split_once("SEEN(") else {
        return Vec::new();
    };
    rest.split(')').next().unwrap().split(", ").collect()
}

/// The call with `with` in place of its `SEEN(…)`.
fn replaced(call: &str, with: &str) -> String {
    let Some((before, rest)) = call.split_once("SEEN(") else {
        return call.to_owned();
    };
    let after = rest.split_once(')').unwrap().1;
    format!("{before}{with}{after}")
}

/// `call` with the terms of [`VALUES`] written out.
fn written(call: &str) -> String {
    VALUES.iter().fold(call.to_owned(), |call, (short, value)| {
        call.replace(short, value)
    })
}

/// Runs `calls` on `target`.
fn show(calls: &[String], target: Target) -> Vec<Shown> {
    let mut main = format!("{IMPORTS}{NATURAL}\n{HELPERS}");
    let mut body = String::new();
    for (i, call) in calls.iter().enumerate() {
        let names: Vec<String> = markers(call).iter().map(|n| format!("{{{n}:?}}")).collect();
        let call = replaced(call, &format!("io::println(\"~ {}\")", names.join(" | ")));
        write!(
            main,
            "\nfn run_{i}() {{\n  let value = {call}\n  io::println(\"= {{value:?}}\")\n}}\n"
        )
        .unwrap();
        writeln!(body, "  run_{i}()").unwrap();
    }
    write!(main, "\nfn main() {{\n{body}}}\n").unwrap();
    let mut out = Vec::new();
    let mut shown = Shown::default();
    for line in run(&main, target).lines() {
        if let Some(args) = line.strip_prefix("~ ") {
            shown
                .seen
                .push(args.split(" | ").map(str::to_owned).collect());
        } else {
            line.strip_prefix("= ")
                .unwrap()
                .clone_into(&mut shown.result);
            out.push(std::mem::take(&mut shown));
        }
    }
    assert_eq!(out.len(), calls.len());
    out
}

/// The type of the value that `{:?}` printed as `text`, the argument `i` of a
/// closure of `path`.
fn type_of(path: &str, i: usize, text: &str) -> &'static str {
    if text.starts_with('"') {
        "String"
    } else if path.starts_with("std::bytes::") && i == 1 {
        "U8"
    } else {
        "Int"
    }
}

/// Claims that contradict what `call` showed.
fn contradict(claims: &mut Claims, path: &str, call: &str, shown: &Shown) {
    let plain = replaced(call, "Nil");
    claims.add(
        "",
        &format!("assert {plain} != {}", shown.result),
        Expect::Refused,
    );
    let names = markers(call);
    let distinct: BTreeSet<&Vec<String>> = shown.seen.iter().collect();
    for values in distinct {
        // The closure is never passed these values together.
        let same: Vec<String> = names
            .iter()
            .zip(values)
            .map(|(name, value)| format!("{name} == {value}"))
            .collect();
        let body = replaced(call, &format!("assert !({})", same.join(" && ")));
        claims.add("", &format!("let _ = {body}"), Expect::Refused);
    }
    for (i, name) in names.iter().enumerate() {
        let values: BTreeSet<&str> = shown.seen.iter().map(|v| v[i].as_str()).collect();
        for value in values {
            // It is never passed this one, which its refined parameter says.
            let n = claims.made.len();
            let ty = type_of(path, i, value);
            let params = parameters(call);
            let refined: Vec<String> = params
                .split(", ")
                .enumerate()
                .map(|(j, param)| {
                    if i == j {
                        format!("{name}: Other{n}")
                    } else {
                        param.to_owned()
                    }
                })
                .collect();
            let refined = refined.join(", ");
            claims.add(
                &format!("type Other{n} = {ty} where v => v != {value}\n\n"),
                &format!("let _ = {}", plain.replacen(params, &refined, 1)),
                Expect::Refused,
            );
        }
    }
}

/// Checks the calls of the cases that `is_mine` picks.
fn calls(is_mine: impl Fn(&Calls) -> bool) {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let cases: Vec<&Calls> = CALLS.iter().filter(|case| is_mine(case)).collect();
    assert!(!cases.is_empty());
    let every: Vec<(&Calls, String, bool)> = cases
        .iter()
        .flat_map(|case| {
            let exact = case.exact.iter().map(|call| (*case, written(call), true));
            exact.chain(case.seen.iter().map(|call| (*case, written(call), false)))
        })
        .collect();
    let known: Vec<String> = cases
        .iter()
        .flat_map(|c| c.known)
        .map(|call| written(call))
        .collect();
    let programs: Vec<String> = every
        .iter()
        .map(|(_, call, _)| call.clone())
        .chain(known.iter().cloned())
        .collect();
    // At the first level one proof serves both targets. The strict level reads
    // the functions with a `Body` where they are called, so it proves the results
    // again; the facts of the other models are the same there.
    let mut first = Claims::new("");
    let mut strict = Claims::new("");
    for target in Target::all() {
        let shown = show(&programs, target);
        for ((case, call, exact), shown) in every.iter().zip(&shown) {
            if *exact {
                let body = format!("assert {call} == {}", shown.result);
                first.add("", &body, Expect::Proved);
                strict.add("", &body, Expect::Proved);
            }
            contradict(&mut first, case.path, call, shown);
        }
        for (holds, shown) in known.iter().zip(&shown[every.len()..]) {
            assert_eq!(shown.result, "True", "{holds}");
            first.add("", &format!("assert {holds}"), Expect::Proved);
            first.add("", &format!("assert !({holds})"), Expect::Refused);
            strict.add("", &format!("assert {holds}"), Expect::Proved);
        }
    }
    let mut wrong = first.check(Target::Native, "", &z3);
    wrong.extend(strict.check(Target::Native, Target::Native.strict(), &z3));
    fail_on(&wrong);
}

/// The module of a case.
fn module(case: &Calls) -> &'static str {
    case.path.split("::").nth(1).unwrap()
}

/// Every case is run by a test below.
#[test]
fn every_module_has_a_test() {
    let source = include_str!("std_models.rs");
    for (module, _) in TYPES {
        let test = format!("integers(\"{module}\")");
        assert!(source.contains(&test), "{module}");
    }
    let modules: BTreeSet<&str> = CALLS.iter().map(module).collect();
    let run = [&OTHERS[..], &["bytes", "list", "map", "set"]].concat();
    assert_eq!(modules, run.into_iter().collect());
}

/// The modules whose few cases share a test.
const OTHERS: [&str; 5] = ["bigint", "bool", "option", "result", "string"];

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_the_modules_with_few_cases() {
    calls(|case| OTHERS.contains(&module(case)));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_bytes() {
    calls(|case| module(case) == "bytes");
}

/// Every third case of `std::list` from `start`, which has the most.
fn calls_of_list(start: usize) {
    let list: Vec<&str> = CALLS
        .iter()
        .filter(|case| module(case) == "list")
        .map(|case| case.path)
        .collect();
    let mine: Vec<&str> = list.into_iter().skip(start).step_by(3).collect();
    calls(|case| mine.contains(&case.path));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_list_1() {
    calls_of_list(0);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_list_2() {
    calls_of_list(1);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_list_3() {
    calls_of_list(2);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_map() {
    calls(|case| module(case) == "map");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn calls_of_set() {
    calls(|case| module(case) == "set");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_int() {
    integers("int");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_i8() {
    integers("i8");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_i16() {
    integers("i16");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_i32() {
    integers("i32");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_i64() {
    integers("i64");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_u8() {
    integers("u8");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_u16() {
    integers("u16");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_u32() {
    integers("u32");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn numbers_of_u64() {
    integers("u64");
}

// Programs.

const STRICT: &str = "\n[verify]\nmodules = [\"app\"]\nlevel = \"strict\"\n";
const FIRST: &str = "\n[verify]\nmodules = [\"app\"]\n";

/// Programs that claim something false through each group of models: the
/// prover refuses every function of them that is not `priv`.
// @decisions: D-2544, D-2545, D-2553, D-2935, D-2936, D-2937, D-2938, D-2939, D-2941, D-2942, D-2958
// @decisions: D-3047
#[test]
fn false_claims_are_not_proved() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    for (name, table, main) in [
        (
            "results",
            FIRST,
            include_str!("std_models/wrong_results.cheby"),
        ),
        (
            "values",
            FIRST,
            include_str!("std_models/wrong_values.cheby"),
        ),
        ("calls", FIRST, include_str!("std_models/wrong_calls.cheby")),
        (
            "recursion",
            FIRST,
            include_str!("std_models/wrong_recursion.cheby"),
        ),
        (
            "strict",
            STRICT,
            include_str!("std_models/wrong_strict.cheby"),
        ),
    ] {
        let out = Package::new(table, main).cheby(&["verify"], Some(&z3));
        assert_eq!(out.status, Some(1), "{name}: {}", out.stderr);
        assert!(out.stdout.contains("proved"), "{name}: {}", out.stderr);
        let refused: BTreeSet<usize> = errors(&out.stderr)
            .iter()
            .flat_map(|part| places(part))
            .collect();
        let functions: Vec<(usize, &str)> = main
            .lines()
            .enumerate()
            .filter(|(_, line)| line.starts_with("fn ") || line.starts_with("priv fn "))
            .map(|(i, line)| (i + 1, line))
            .collect();
        for (i, (first, line)) in functions.iter().enumerate() {
            let next = functions.get(i + 1).map_or(usize::MAX, |(line, _)| *line);
            if line.starts_with("fn ") && !line.starts_with("fn main(") {
                assert!(
                    refused.range(first..&next).next().is_some(),
                    "{name}: `{line}` is proved\n{}{}",
                    out.stdout,
                    out.stderr
                );
            }
        }
    }
}

/// What the models are for: folds over a `List<Port>`, functions given by name,
/// and the contents of maps and sets. The program then runs without the checks
/// that the proofs leave out.
// @decisions: D-2545, D-2553, D-2935, D-2936, D-2937, D-2939, D-2958
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn a_fold_over_a_list_of_ports_verifies() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let package = Package::new(FIRST, include_str!("std_models/right.cheby"));
    let out = package.cheby(&["verify"], Some(&z3));
    assert_eq!(out.status, Some(0), "{}{}", out.stdout, out.stderr);
    assert!(
        out.stdout.contains(" 0 disproved, 0 not proved\n"),
        "{}",
        out.stdout
    );
    for target in Target::all() {
        assert_eq!(
            package.run(target),
            "(523, 523, [0, 1], [2, 3], [3, 0], [4, 5], [], 102)\n\
             (Some(443), Some(4), Ok(6), 53, 80, 133, [9], Some(1), 21, Some(2), [79])\n\
             [0, 1]\n",
            "{target:?}"
        );
    }
}

/// The strict level proves the overflow points of a modelled function where
/// it is called, and the report lists the functions that it assumes not to
/// overflow.
// @decisions: D-2544, D-2935, D-2938, D-2944, D-2946
#[test]
fn the_strict_level_knows_where_std_overflows() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let package = Package::new(STRICT, include_str!("std_models/right_strict.cheby"));
    let out = package.cheby(&["verify"], Some(&z3));
    assert_eq!(out.status, Some(0), "{}{}", out.stdout, out.stderr);
    assert!(
        out.stdout.contains(
            "\nassumed that no arithmetic overflows in `std::int::pow`, `std::list::sum`\n"
        ),
        "{}",
        out.stdout
    );
}
