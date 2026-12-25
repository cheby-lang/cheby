//! Small packages with contracts from a seed, for the test that the proofs of
//! `cheby verify` change nothing that a program does (D-3077).
//!
//! A random program panics early and shows little, so each module of a package
//! is one of a few families that once broke the prover, with random clauses,
//! constants and shapes: functions that call themselves in tail position or
//! modulo cons with clauses that hold only together, local functions, updates,
//! forms whose parts are evaluated in an order that shows, packages of
//! interfaces, function values with refined parameters, an interpolation's
//! `show`, mutual tail calls, clauses that call functions of a module that is
//! not verified, orders of a type's own, interfaces that a recursive function
//! meets for some arguments only, functions of a type with effects, function
//! values in handles, foreign functions with a body in Cheby, a second package
//! with proofs of its own, and the parts of lists whose elements meet a
//! condition.
//!
//! `main` calls each function alone for each value of a grid, catches its panic
//! and prints the value or the panic, so one function hides no other.
//!
//! [`Package::edited`] is the same package with one number of each module changed: the
//! lines that were proved before the edit must hold no check back after it.

use std::fmt::Write as _;
use std::path::Path;

use crate::progen::source::Source;

mod depends;
mod duties;
mod effects;
mod handles;
mod twins;

/// Marks a number of a verified module, which an edit may change.
const MARK: char = '\u{1}';

/// The values that a parameter of type `Int` is called with.
const INTS: &[&str] = &["-2", "-1", "0", "1", "2", "3"];
/// Those of a parameter that a recursion counts down.
const COUNTS: &[&str] = &["0", "1", "2"];
/// Those of a parameter that is a list of `Int`.
const LISTS: &[&str] = &["[]", "[1]", "[-1]", "[0, 2]", "[1, 2, 3]", "[2, 1, 0]"];
/// Those of a parameter of type `U8`.
const BYTES: &[&str] = &["0", "1", "55", "56", "120", "200", "254", "255"];

/// The module that is not verified: what its functions give, the prover does not
/// know.
const LOW: &str = "\
//! Functions of which nothing is proved.
import std::channel
import std::list
import std::string

pub fn ticks() -> channel::Receiver<Int> {
  let (tx, rx) = channel::new(64)
  let _ = channel::send_all(tx, list::range(1, 65))
  rx
}

pub fn tick(rx: channel::Receiver<Int>) -> Int {
  case channel::receive(rx) {
    Ok(n) => n
    Err(_) => 0
  }
}

pub fn some(n: Int) -> Int {
  let text = \"{n:?}\"
  string::length(text) - 1
}

pub fn fine(n: Int) -> Bool {
  some(n) > 0 || n > 1
}

pub fn kept(n: Int) -> Int
  ensures r => r >= n
{
  n + some(n)
}

pub fn broken(n: Int) -> Int
  ensures r => r > 0
{
  some(n) + n
}
";

/// Where the package that a generated one depends on is, from its root.
pub const DEPENDENCY: &str = "dep";

/// A generated package.
#[derive(Clone, Debug)]
pub struct Package {
    /// The names and texts of its verified modules, with marked numbers.
    modules: Vec<(String, String)>,
    /// The verified module of the package that it depends on.
    rules: String,
    /// Other files, by their paths.
    files: Vec<(String, String)>,
    main: String,
    /// How many functions `main` calls.
    pub functions: usize,
}

/// The package of `seed`: one module of each family.
#[must_use]
pub fn package(seed: u64) -> Package {
    let mut modules = Vec::new();
    let mut rules = String::new();
    let mut files = Vec::new();
    let mut main = String::new();
    let mut functions = 0_usize;
    for (at, &(name, family)) in FAMILIES.iter().enumerate() {
        let at = u64::try_from(at).unwrap_or(0);
        // Each family has choices of its own, so one that changes moves no
        // other.
        let mut module = Module {
            source: Source::Seeded(seed.wrapping_mul(64).wrapping_add(at)),
            text: String::new(),
            calls: String::new(),
            rules: String::new(),
            files: Vec::new(),
            name,
            functions: 0,
        };
        family(&mut module);
        main.push_str(&module.calls);
        functions = functions.saturating_add(module.functions);
        rules.push_str(&module.rules);
        files.append(&mut module.files);
        modules.push((name.to_owned(), with_imports(&module.text)));
    }
    Package {
        modules,
        rules: format!("//! A generated module of a dependency.\n{rules}"),
        files,
        main,
        functions,
    }
}

impl Package {
    /// Writes the package to `root`.
    ///
    /// # Errors
    ///
    /// A message when a file cannot be written.
    pub fn write(&self, root: &Path) -> Result<(), String> {
        let put = |path: &str, text: &str| {
            std::fs::write(root.join(path), text).map_err(|e| format!("cannot write {path}: {e}"))
        };
        for dir in ["src", DEPENDENCY, "dep/src"] {
            std::fs::create_dir_all(root.join(dir)).map_err(|e| e.to_string())?;
        }
        let mut listed = Vec::new();
        let mut imports = String::new();
        for (name, text) in &self.modules {
            put(&format!("src/{name}.cheby"), &text.replace(MARK, ""))?;
            listed.push(format!("\"app::{name}\""));
            let _ = writeln!(imports, "import app::{name}");
        }
        put("src/low.cheby", LOW)?;
        for (path, text) in &self.files {
            put(path, text)?;
        }
        put("dep/src/rules.cheby", &self.rules.replace(MARK, ""))?;
        put(
            "dep/cheby.toml",
            "name = \"dep\"\nkind = \"library\"\nversion = \"0.1.0\"\n\n\
             [verify]\nmodules = [\"dep::rules\"]\n",
        )?;
        put(
            "cheby.toml",
            &format!(
                "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [\"foreign\"]\n\n\
                 [dependencies]\ndep = {{ path = \"{DEPENDENCY}\" }}\n\n\
                 [verify]\nmodules = [{}]\n",
                listed.join(", ")
            ),
        )?;
        put(
            "src/main.cheby",
            &format!(
                "//! Calls every function alone.\n\
                 import std::fiber\nimport std::io\n\n{imports}\n\
                 fn attempt<T>(label: String, run_it: fn() -> T) {{\n  \
                   let res = fiber::scope(fn(sc) {{ fiber::join(fiber::spawn(sc, run_it)) }})\n  \
                   case res {{\n    \
                     Ok(val) => io::println(\"{{label}}: {{val:?}}\")\n    \
                     Err(why) => io::println(\"{{label}}: PANIC {{why:?}}\")\n  \
                   }}\n}}\n\nfn main() {{\n{}}}\n",
                self.main
            ),
        )
    }

    /// The package with one number of each verified module changed.
    #[must_use]
    pub fn edited(&self, seed: u64) -> Self {
        let mut source = Source::Seeded(!seed);
        let mut out = self.clone();
        let own = out.modules.iter_mut().map(|(_, text)| text);
        for text in own.chain([&mut out.rules]) {
            let marks: Vec<usize> = text.match_indices(MARK).map(|(at, _)| at).collect();
            if marks.is_empty() {
                continue;
            }
            let at = marks[source.below(marks.len())];
            let by = if source.chance(50) { 1 } else { -1 };
            let (before, rest) = text.split_at(at);
            let rest = rest.trim_start_matches(MARK);
            let end = rest
                .char_indices()
                .find(|&(i, c)| !(c.is_ascii_digit() || i == 0 && c == '-'))
                .map_or(rest.len(), |(i, _)| i);
            let (number, after) = rest.split_at(end);
            let number = number.parse::<i64>().map_or(0, |n| n.saturating_add(by));
            *text = format!("{before}{number}{after}");
        }
        out
    }
}

/// `text` after the imports of the modules it names.
fn with_imports(text: &str) -> String {
    let std: Vec<String> = [
        "channel", "context", "fiber", "heap", "int", "list", "selector", "string",
    ]
    .iter()
    .filter(|name| text.contains(&format!("{name}::")))
    .map(|name| format!("import std::{name}\n"))
    .collect();
    let gap = if std.is_empty() { "" } else { "\n" };
    let dep = if text.contains("rules::") {
        "import dep::rules\n\n"
    } else {
        ""
    };
    let own = if text.contains("low::") {
        "import app::low\n"
    } else {
        ""
    };
    let std = std.concat();
    format!("//! A generated module.\n{std}{gap}{dep}{own}{text}")
}

type Family = fn(&mut Module);

/// The families of modules, by the name of the module.
const FAMILIES: &[(&str, Family)] = &[
    ("cons", cons),
    ("deep", deep),
    ("depends", depends::depends),
    ("duties", duties::duties),
    ("effects", effects::effects),
    ("handles", handles::handles),
    ("heaps", effects::heaps),
    ("limits", limits),
    ("lists", lists),
    ("locals", locals),
    ("low_clauses", low_clauses),
    ("mutual", mutual),
    ("orders", orders),
    ("shown", shown),
    ("sorts", sorts),
    ("tails", tails),
    ("twins", twins::twins),
    ("updates", updates),
    ("values", values),
    // A family's place gives its choices, so a new one comes last.
    ("parts", parts),
];

/// A module that is being written.
struct Module {
    source: Source,
    text: String,
    /// The lines of `main` that call its functions.
    calls: String,
    /// What it adds to the dependency's module, and files beside it.
    rules: String,
    files: Vec<(String, String)>,
    name: &'static str,
    functions: usize,
}

impl Module {
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        let at = self.source.below(of.len());
        of.get(at).copied().unwrap_or_default()
    }

    /// One of `of`, marked as a number that an edit may change.
    fn number(&mut self, of: &[&str]) -> String {
        format!("{MARK}{}", self.pick(of))
    }

    fn small(&mut self) -> String {
        self.number(&["0", "1", "1", "2", "-1"])
    }

    /// A condition on the number `of`, often one that 0 breaks, since 0 is what
    /// [`LOW`]'s functions give most often.
    fn atom(&mut self, of: &str) -> String {
        if self.source.chance(40) {
            return format!("{of} != {MARK}0");
        }
        let op = self.pick(&["!=", ">=", ">", "<=", "=="]);
        format!("{of} {op} {}", self.small())
    }

    /// Clauses on `about` that hold only together, or a few alone, and the
    /// condition they are made from: each is split by a case of `by`.
    fn split(&mut self, by: &str, about: &str) -> (Vec<String>, String) {
        let atom = self.atom(about);
        let k = self.small();
        let mut out = match self.source.below(5) {
            0 | 1 => vec![
                format!("{by} == {k} || {atom}"),
                format!("{by} != {k} || {atom}"),
            ],
            2 => vec![
                format!("{by} >= {k} || {atom}"),
                format!("{by} < {k} || {atom}"),
            ],
            3 => vec![atom.clone()],
            _ => {
                let other = self.atom(about);
                vec![atom.clone(), format!("{by} <= {k} || {other}")]
            }
        };
        if self.source.chance(50) {
            out.reverse();
        }
        (out, atom)
    }

    /// The `ensures` lines of `clauses`, indented by `indent`.
    fn ensures(clauses: &[String], indent: &str) -> String {
        clauses.iter().fold(String::new(), |mut out, clause| {
            let _ = writeln!(out, "{indent}ensures r => {clause}");
            out
        })
    }

    /// A number that the prover often knows nothing of.
    fn base(&mut self, x: &str) -> String {
        match self.source.below(6) {
            0 => x.to_owned(),
            1 => self.small(),
            2 => format!("low::kept({x}) - {}", self.small()),
            3 => format!("low::some({x}) + {}", self.small()),
            _ => format!("0 + low::some({x})"),
        }
    }

    fn step(&mut self, x: &str) -> String {
        match self.source.below(4) {
            0 => format!("{x} + {}", self.small()),
            1 => format!("{x} - {}", self.small()),
            2 => format!("low::some({x})"),
            _ => x.to_owned(),
        }
    }

    /// Adds the function `name` with the source `text`, which `main` calls for
    /// every pair of values of `grids`.
    fn function(&mut self, name: &str, text: &str, grids: &[&[&str]]) {
        self.item(text);
        self.functions = self.functions.saturating_add(1);
        let mut calls = vec![String::new()];
        for grid in grids {
            calls = calls
                .iter()
                .flat_map(|before| {
                    grid.iter().map(move |value| {
                        let gap = if before.is_empty() { "" } else { ", " };
                        format!("{before}{gap}{value}")
                    })
                })
                .collect();
        }
        for args in calls {
            let call = format!("{}::{name}({args})", self.name);
            let _ = writeln!(self.calls, "  attempt(\"{call}\", fn() {{ {call} }})");
        }
    }

    fn item(&mut self, text: &str) {
        self.text.push('\n');
        self.text.push_str(text);
        self.text.push('\n');
    }

    /// A caller of the function `callee` of a number, or of two, that relies on
    /// `atom`, a condition on `r`.
    fn user(&mut self, name: &str, callee: &str, atom: &str) {
        let k = self.pick(COUNTS);
        let body = if self.source.chance(50) {
            format!("  let r = {callee}({k}, x)\n  assert {atom}\n  r")
        } else {
            format!("  let z = {callee}({k}, x)\n  z")
        };
        let text = format!("fn {name}(x: Int) -> Int\n  ensures r => {atom}\n{{\n{body}\n}}");
        self.function(name, &text, &[INTS]);
    }
}

/// Self tail calls: a build checks the clauses for the outermost call alone.
fn tails(m: &mut Module) {
    let alias = m.atom("v");
    m.item(&format!("type Kept = Int where v => {alias}"));
    for i in 0..3 {
        let name = format!("tail{i}");
        let by = m.pick(&["n", "n", "x"]);
        let (clauses, atom) = m.split(by, "r");
        let ret = m.pick(&["Int", "Int", "Kept"]);
        let (base, step) = (m.base("x"), m.step("x"));
        let text = format!(
            "fn {name}(n: Int, x: Int) -> {ret}\n{}{{\n  case n <= 0 {{\n    \
             True => {base}\n    False => {name}(n - 1, {step})\n  }}\n}}",
            Module::ensures(&clauses, "  ")
        );
        m.function(&name, &text, &[COUNTS, INTS]);
        m.user(&format!("use{i}"), &name, &atom);
    }
}

/// The same in a local function.
fn locals(m: &mut Module) {
    for i in 0..2 {
        let name = format!("outer{i}");
        let by = m.pick(&["m", "m", "y"]);
        let (clauses, atom) = m.split(by, "r");
        let from = m.pick(&["y", "x"]);
        let (base, step) = (m.base(from), m.step("y"));
        let k = m.pick(COUNTS);
        let text = format!(
            "fn {name}(x: Int) -> Int\n  ensures r => {atom}\n{{\n  \
             fn step(m: Int, y: Int) -> Int\n{}  {{\n    case m <= 0 {{\n      \
             True => {base}\n      False => step(m - 1, {step})\n    }}\n  }}\n  \
             let z = step({k}, x)\n  z\n}}",
            Module::ensures(&clauses, "    ")
        );
        m.function(&name, &text, &[INTS]);
    }
}

/// Self calls modulo cons, with an invariant or without.
fn cons(m: &mut Module) {
    let (node, inner, build) = match m.source.below(5) {
        0 => ("Node(Int, T)", "Node(_, End(k))", "Node(n, NEXT)"),
        1 => (
            "Node { v: Int, rest: T }",
            "Node { rest: End(k), .. }",
            "Node { v: n, rest: NEXT }",
        ),
        2 => ("Node((Int, T))", "Node((_, End(k)))", "Node((n, NEXT))"),
        3 => ("Node(Option<T>)", "Node(Some(End(k)))", "Node(Some(NEXT))"),
        _ => {
            m.item("type Cell {\n  v: Int,\n  rest: T,\n}");
            (
                "Node(Cell)",
                "Node(Cell { rest: End(k), .. })",
                "Node(Cell { ..Cell { v: n, rest: End(1) }, rest: NEXT })",
            )
        }
    };
    let atom = m.atom("k");
    let invariant = if m.source.chance(50) {
        format!("\ninvariant t => case t {{\n  {inner} => {atom}\n  _ => True\n}}")
    } else {
        String::new()
    };
    m.item(&format!("type T {{\n  End(Int),\n  {node},\n}}{invariant}"));
    for (name, pattern) in [("top", "End(k)"), ("next", inner)] {
        m.item(&format!(
            "fn {name}(t: T) -> Bool {{\n  case t {{\n    {pattern} => {atom}\n    \
             _ => True\n  }}\n}}"
        ));
    }
    let mut clauses = vec!["top(r)".to_owned(), "next(r)".to_owned()];
    if m.source.chance(50) {
        clauses.reverse();
    }
    if m.source.chance(30) {
        clauses.pop();
    }
    let (base, step) = (m.base("x"), m.step("x"));
    let build = build.replace("NEXT", &format!("build(n - 1, {step})"));
    let text = format!(
        "fn build(n: Int, x: Int) -> T\n{}{{\n  case n <= 0 {{\n    \
         True => End({base})\n    False => {build}\n  }}\n}}",
        Module::ensures(&clauses, "  ")
    );
    m.function("build", &text, &[COUNTS, INTS]);
    let (k, other) = (m.pick(COUNTS), m.small());
    let text = format!(
        "fn last(x: Int) -> Int\n  ensures k => {atom} || k == {other}\n{{\n  \
         let t = build({k}, x)\n  let z = case t {{\n    End(k) => k\n    {inner} => k\n    \
         _ => {other}\n  }}\n  z\n}}"
    );
    m.function("last", &text, &[INTS]);
}

/// The same with lists, in a local function too.
fn lists(m: &mut Module) {
    let atom = m.atom("k");
    for (name, pattern) in [("one", "[k]"), ("two", "[_, k]")] {
        m.item(&format!(
            "fn {name}(t: List<Int>) -> Bool {{\n  case t {{\n    {pattern} => {atom}\n    \
             _ => True\n  }}\n}}"
        ));
    }
    let clauses = ["one(r)".to_owned(), "two(r)".to_owned()];
    let base = m.base("x");
    let text = format!(
        "fn build(n: Int, x: Int) -> List<Int>\n{}{{\n  case n <= 0 {{\n    \
         True => [{base}]\n    False => [n, ..build(n - 1, x)]\n  }}\n}}",
        Module::ensures(&clauses, "  ")
    );
    m.function("build", &text, &[COUNTS, INTS]);
    let base = m.base("x");
    let text = format!(
        "fn outer(n: Int, x: Int) -> List<Int> {{\n  fn step(m: Int) -> List<Int>\n{}  {{\n    \
         case m <= 0 {{\n      True => [{base}]\n      False => [m, ..step(m - 1)]\n    }}\n  }}\n  \
         step(n)\n}}",
        Module::ensures(&clauses, "    ")
    );
    m.function("outer", &text, &[COUNTS, INTS]);
}

/// Values with an invariant, built, updated and read.
fn updates(m: &mut Module) {
    let gap = m.small();
    m.item(&format!(
        "type Span {{\n  lo: Int,\n  hi: Int,\n  at: Int,\n}}\n\
         invariant v => v.lo <= v.hi + {gap}"
    ));
    m.item("type Outer {\n  span: Span,\n  more: Int,\n}");
    let far = m.small();
    m.item(&format!(
        "fn make(a: Int) -> Span\n  ensures r => r.lo == a\n{{\n  \
         let v = Span {{ hi: a + {far}, lo: a, at: 0 }}\n  v\n}}"
    ));
    for i in 0..3 {
        let name = format!("update{i}");
        let (lo, hi) = (m.base("a"), m.base("b"));
        let update = match m.source.below(4) {
            0 => format!("Span {{ ..make(a), hi: {hi} }}"),
            1 => format!("Span {{ ..make(b), lo: {lo}, hi: {hi} }}"),
            2 => format!("Span {{ ..make(a), at: {hi} }}"),
            _ => format!("(Outer {{ ..Outer {{ span: make(a), more: b }}, span.hi: {hi} }}).span"),
        };
        let atom = m.atom("r");
        let clause = m.pick(&["r <= u", "r <= b", "ATOM"]);
        let clause = clause.replace("ATOM", &atom).replace('u', "b + 1");
        let text = format!(
            "fn {name}(a: Int, b: Int) -> Int\n  ensures r => {clause}\n{{\n  \
             let u = {update}\n  assert u.lo <= u.hi + {gap}\n  u.lo\n}}"
        );
        m.function(&name, &text, &[INTS, INTS]);
    }
}

/// Forms with two parts: one whose call has a precondition, and one that
/// overflows for some of the values that break it. What a build reports says
/// which it evaluated first (§5.15.1).
fn orders(m: &mut Module) {
    const LIMITS: &[&str] = &["50", "100", "200", "250"];
    let limit = m.number(LIMITS);
    m.item(&format!(
        "type Two {{\n  a: U8,\n  b: U8,\n}}\n\n\
         fn low_one(x: U8) -> U8\n  requires x < {limit}\n{{\n  x\n}}\n\n\
         fn adder(x: U8) -> fn(U8) -> U8\n  requires x < {limit}\n{{\n  \
           fn(y: U8) {{ y }}\n}}\n\n\
         fn both(a: U8, _b: U8) -> U8 {{\n  a\n}}"
    ));
    let forms = [
        "adder(x)(OVER)",
        "(case x > 9 {\n    True => adder(x)\n    False => adder(OVER)\n  })(OVER)",
        "both(P, Q)",
        "x |> both(P, _)",
        "P |> (adder(Q))",
        "OVER |> (adder(x))",
        "{\n    let (a, _) = (P, Q)\n    a\n  }",
        "{\n    let items = [P, Q]\n    list::length(items)\n  }",
        "(Two { b: P, a: Q }).a",
        "(Two { ..Two { a: P, b: x }, b: Q }).a",
        "{\n    let text = P == Q\n    text\n  }",
        "case P, Q {\n    0, _ => x\n    a, _ => a\n  }",
        "case P > 9 && Q > 9 {\n    True => x\n    False => 0\n  }",
    ];
    for i in 0..4 {
        let form = m.pick(&forms);
        let k = m.number(&["1", "56", "100", "200"]);
        let over = format!("x + {k}");
        let (p, q) = if m.source.chance(50) {
            ("low_one(x)", over.as_str())
        } else {
            (over.as_str(), "low_one(x)")
        };
        let ret = if form.contains("length") {
            "Int"
        } else if form.contains("text") {
            "Bool"
        } else {
            "U8"
        };
        let body = form.replace("OVER", &over).replace('P', p).replace('Q', q);
        let name = format!("order{i}");
        let text = format!("fn {name}(x: U8) -> {ret} {{\n  {body}\n}}");
        m.function(&name, &text, &[BYTES]);
    }
}

/// Packages of an interface with clauses, through a bound and a `dyn` value.
fn limits(m: &mut Module) {
    let (least, atom) = (m.small(), m.atom("r"));
    let promise = m.pick(&["r >= by", "ATOM"]).replace("ATOM", &atom);
    m.item(&format!(
        "interface Lim {{\n  fn lim(it: Self, by: Int) -> Int\n    \
         requires by >= {least}\n    ensures r => {promise}\n}}\n\n\
         type W {{\n  W(Int),\n}}"
    ));
    let (clauses, _) = m.split("w", "r");
    let clauses: Vec<String> = clauses.iter().map(|c| c.replace("w ", "by ")).collect();
    let own = if m.source.chance(50) {
        Module::ensures(&clauses, "  ")
    } else {
        String::new()
    };
    let (gap, base) = (if own.is_empty() { " {" } else { "\n" }, m.base("by"));
    let open = if own.is_empty() { "" } else { "{" };
    let body = match m.source.below(3) {
        0 => format!("int::max(w, {base})"),
        1 => format!("case w <= 0 {{\n    True => {base}\n    False => lim(W(w - 1), by)\n  }}"),
        _ => base,
    };
    m.item(&format!(
        "fn lim(it: W, by: Int) -> Int{gap}{own}{open}\n  let W(w) = it\n  {body}\n}}"
    ));
    m.item(&format!(
        "fn over<T: Lim>(t: T, by: Int) -> Int\n  requires by >= {least}\n  \
         ensures r => {promise}\n{{\n  let z = Lim::lim(t, by)\n  z\n}}"
    ));
    let text = format!(
        "fn bound(w: Int, by: Int) -> Int\n  ensures r => {promise}\n{{\n  \
         let z = over(W(w), by)\n  z\n}}"
    );
    m.function("bound", &text, &[COUNTS, INTS]);
    let text = format!(
        "fn as_dyn(w: Int, by: Int) -> Int\n  ensures r => {promise}\n{{\n  \
         let d: dyn Lim = W(w)\n  let z = Lim::lim(d, by)\n  z\n}}"
    );
    m.function("as_dyn", &text, &[COUNTS, INTS]);
}

/// Self calls at other type arguments, whose packages are not the caller's.
fn deep(m: &mut Module) {
    m.item(
        "interface Size {\n  fn size(it: Self) -> Int\n}\n\n\
         type Leaf {\n  Leaf(Int),\n}\n\n\
         fn size(it: Leaf) -> Int {\n  let Leaf(k) = it\n  k\n}",
    );
    let (atom, k) = (m.atom("r"), m.small());
    let subject = m.atom("Size::size(x)");
    let (base, next) = (m.base("n"), m.pick(&["x", "Leaf(7)", "Leaf(n)"]));
    let clauses = [
        format!("{subject} || {atom}"),
        format!("n <= {k} || {subject} || {atom}"),
    ];
    let ensures = Module::ensures(&clauses, "  ");
    m.item(&format!(
        "fn sink<T: Size>(n: Int, x: T) -> Int\n{ensures}{{\n  case n <= 0 {{\n    \
         True => {base}\n    False => sink(n - 1, {next})\n  }}\n}}"
    ));
    let text = "fn sinks(n: Int, k: Int) -> Int {\n  sink(n, Leaf(k))\n}";
    m.function("sinks", text, &[COUNTS, INTS]);
    let atom = m.atom("list::length(r)");
    m.item(&format!(
        "fn chain<T: Size>(n: Int, x: T) -> List<Int>\n  ensures r => {subject} || {atom}\n\
         {{\n  case n <= 0 {{\n    True => []\n    \
         False => [Size::size(x), ..chain(n - 1, {next})]\n  }}\n}}"
    ));
    let text = "fn chains(n: Int, k: Int) -> List<Int> {\n  chain(n, Leaf(k))\n}";
    m.function("chains", text, &[COUNTS, INTS]);
    let (long, next) = (
        m.number(&["1", "2", "8"]),
        m.pick(&["(n, x)", "\"other\"", "x"]),
    );
    m.item(&format!(
        "fn wide<T: Show>(n: Int, x: T) -> List<Int>\n  \
         ensures r => string::length(\"{{x}}\") > {long} || {atom}\n{{\n  case n <= 0 {{\n    \
         True => []\n    False => [string::length(\"{{x}}\"), ..wide(n - 1, {next})]\n  }}\n}}"
    ));
    let text = "fn wides(n: Int, k: Int) -> List<Int> {\n  wide(n, k)\n}";
    m.function("wides", text, &[COUNTS, INTS]);
}

/// Function values whose parameters have refined types.
fn values(m: &mut Module) {
    let alias = m.atom("v");
    m.item(&format!(
        "type Kept = Int where v => {alias}\n\n\
         fn need(v: Kept) -> Int {{\n  v\n}}\n\n\
         fn apply(f: fn(Kept) -> Int, x: Int) -> Int\n  requires {}\n{{\n  f(x)\n}}",
        alias.replace('v', "x")
    ));
    let taken = m.pick(&["Int", "Kept"]);
    let (more, step) = (m.base("n"), m.base("x"));
    m.item(&format!(
        "fn made(n: Int) -> List<fn(Kept) -> Int> {{\n  case n <= 0 {{\n    \
         True => [need]\n    False => [fn(v) {{ need(v) + {more} }}, ..made(n - 1)]\n  }}\n}}\n\n\
         fn first(all: List<fn({taken}) -> Int>, x: Int) -> Int {{\n  case all {{\n    \
         [f, ..] => f(x)\n    [] => 0\n  }}\n}}"
    ));
    let text = "fn through(n: Int, x: Int) -> Int {\n  first(made(n), x)\n}";
    m.function("through", text, &[COUNTS, INTS]);
    let text = format!(
        "fn applies(n: Int, x: Int) -> Int {{\n  \
         apply(fn(v) {{ need(v) + {more} }}, {step})\n}}"
    );
    m.function("applies", &text, &[COUNTS, INTS]);
    let text = "fn maps(n: Int, x: Int) -> List<Int> {\n  \
                let g = fn(v: Kept) { need(v) + n }\n  list::map([x, n], g)\n}";
    m.function("maps", text, &[COUNTS, INTS]);
}

/// An interpolation calls the `show` of a type, which has clauses.
fn shown(m: &mut Module) {
    let atom = m.atom("w.n");
    m.item(&format!(
        "type S {{\n  n: Int,\n}}\n\n\
         fn show(w: S) -> String\n  requires {atom}\n{{\n  let n = w.n\n  \"S{{n}}\"\n}}"
    ));
    let clause = match m.source.below(3) {
        0 => m.atom("r"),
        _ => atom.replace("w.n", "r"),
    };
    let base = m.base("x");
    let text = format!(
        "fn count(x: Int) -> Int\n  ensures r => {clause}\n{{\n  \
         let w = S {{ n: {base} }}\n  let _ = \"{{w}}\"\n  w.n\n}}"
    );
    m.function("count", &text, &[INTS]);
}

/// Functions that call each other in tail position, which skips the clauses.
fn mutual(m: &mut Module) {
    let atom = m.atom("r");
    for (name, other) in [("ping", "pong"), ("pong", "ping")] {
        let (mut clauses, _) = m.split("n", "r");
        if m.source.chance(60) {
            clauses = vec![atom.clone()];
        }
        let (base, step) = (m.base("x"), m.step("x"));
        let text = format!(
            "fn {name}(n: Int, x: Int) -> Int\n{}{{\n  case n <= 0 {{\n    \
             True => {base}\n    False => {other}(n - 1, {step})\n  }}\n}}",
            Module::ensures(&clauses, "  ")
        );
        m.function(name, &text, &[COUNTS, INTS]);
    }
    m.user("rally", "ping", &atom);
}

/// Clauses that call functions of a module that is not verified.
fn low_clauses(m: &mut Module) {
    let k = m.small();
    let promise = m
        .pick(&["low::fine(r)", "low::broken(x) > K", "low::kept(r) >= r"])
        .replace('K', &k);
    let base = m.base("x");
    let text = format!(
        "fn gives(n: Int, x: Int) -> Int\n  ensures r => {promise}\n{{\n  \
         let z = {base}\n  z + n\n}}"
    );
    m.function("gives", &text, &[COUNTS, INTS]);
    let atom = m.atom("r");
    let calls = m.pick(&["low::broken(x)", "low::kept(x)", "gives(1, x)"]);
    let text = format!(
        "fn takes(x: Int) -> Int\n  requires low::kept(x) >= x\n  \
         ensures r => {promise} || {atom}\n{{\n  let r = {calls}\n  \
         assert {promise}\n  r\n}}"
    );
    m.function("takes", &text, &[INTS]);
}

/// A type with an order of its own, which keeps the law of `Compare` or not.
fn sorts(m: &mut Module) {
    m.item("type Key {\n  Key(Int),\n}");
    let k = m.small();
    let body = match m.source.below(5) {
        0 => "int::compare(m, n)".to_owned(),
        1 => "int::compare(n, m)".to_owned(),
        2 => format!("int::compare(m, n + {k})"),
        3 => "int::compare(low::some(m), low::some(n))".to_owned(),
        _ => format!(
            "case m > {k} && n > {k} {{\n    True => compare(Key(m - 1), Key(n - 1))\n    \
             False => int::compare(m, n)\n  }}"
        ),
    };
    m.item(&format!(
        "fn compare(a: Key, b: Key) -> Order {{\n  let Key(m) = a\n  let Key(n) = b\n  {body}\n}}"
    ));
    let text = "fn sorted(m: Int, n: Int) -> List<Key> {\n  \
                list::sort([Key(m), Key(n), Key(m)])\n}";
    m.function("sorted", text, &[INTS, INTS]);
    let text = "fn less(m: Int, n: Int) -> Bool\n  \
                ensures r => !r || Key(n) > Key(m)\n{\n  let z = Key(m) < Key(n)\n  z\n}";
    m.function("less", text, &[INTS, INTS]);
}

/// Lists whose every element meets a condition, their parts, and lists that are
/// made from them: the rest, the first elements, an element put in, and an
/// index.
fn parts(m: &mut Module) {
    let atom = m.atom("v");
    let claim = if m.source.chance(60) {
        atom.clone()
    } else {
        m.atom("v")
    };
    m.item(&format!(
        "type Kept = Int where v => {atom}\n\n\
         fn every(t: List<Int>) -> Bool {{\n  list::all(t, fn(v) {{ {claim} }})\n}}"
    ));
    let forms = [
        "case t {\n    [_, ..rest] => rest\n    [] => []\n  }",
        "case t {\n    [_, _, ..rest] => rest\n    _ => t\n  }",
        "case t {\n    [a, b, ..rest] => [b, a, ..rest]\n    _ => t\n  }",
        "case t {\n    [a, _, ..rest] => [a, ..rest]\n    _ => [NEW, ..t]\n  }",
        "case t {\n    [a, ..rest] => [a, NEW, ..rest]\n    [] => [NEW]\n  }",
        "[NEW, ..t]",
        "list::push(t, NEW)",
        "list::append(t, [NEW])",
        "list::append(list::drop(t, AT), t)",
        "list::take(t, AT)",
    ];
    for i in 0..4 {
        let form = m.pick(&forms);
        let new = if m.source.chance(50) {
            m.small()
        } else {
            m.base("x")
        };
        let body = form.replace("NEW", &new).replace("AT", &m.small());
        let (taken, clause) = match m.source.below(4) {
            0 => (
                "List<Int>",
                "  requires every(t)\n  ensures r => every(r)\n",
            ),
            1 => ("List<Int>", "  ensures r => !every(t) || every(r)\n"),
            _ => ("List<Kept>", "  ensures r => every(r)\n"),
        };
        let given = m.pick(&["List<Int>", "List<Int>", "List<Kept>"]);
        let name = format!("part{i}");
        let text = format!("fn {name}(t: {taken}, x: Int) -> {given}\n{clause}{{\n  {body}\n}}");
        m.function(&name, &text, &[LISTS, INTS]);
    }
    let (from, other) = (
        m.pick(&["[v, ..]", "[_, v, ..]", "[_, _, v, ..]"]),
        m.small(),
    );
    let text = format!(
        "fn at(t: List<Kept>) -> Int\n  ensures v => {claim} || v == {other}\n{{\n  \
         case t {{\n    {from} => v\n    _ => {other}\n  }}\n}}"
    );
    m.function("at", &text, &[LISTS]);
    let total = m.atom("r");
    let text = format!(
        "fn total(t: List<Kept>) -> Int\n  ensures r => {total} || t == []\n{{\n  \
         case t {{\n    [v] => v\n    [v, ..rest] => v + total(rest)\n    [] => 0\n  }}\n}}"
    );
    m.function("total", &text, &[LISTS]);
    m.item(
        "fn rising(t: List<Int>, least: Int) -> Bool {\n  case t {\n    \
         [v, ..rest] => least <= v && rising(rest, v)\n    [] => True\n  }\n}",
    );
    let (op, below) = (m.pick(&["<", "<", "<=", ">"]), m.pick(&["v", "v", "least"]));
    let text = format!(
        "fn insert(t: List<Int>, x: Int, least: Int) -> List<Int>\n  \
         requires rising(t, least) && least <= x\n  ensures r => rising(r, least)\n{{\n  \
         case t {{\n    [v, ..rest] when v {op} x => [v, ..insert(rest, x, {below})]\n    \
         _ => [x, ..t]\n  }}\n}}"
    );
    m.function("insert", &text, &[LISTS, INTS, &["-1", "0"]]);
}
