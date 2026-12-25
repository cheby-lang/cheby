//! The link of records that are made by hand.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Entry, Flat, Linked, Maps, OutFile, Targets, link};
use crate::ast::prec;
use crate::bundle::{self, What};
use crate::foreign::{Files, Target};
use crate::record::{
    Arg, Atom, Body, Callee, Func, Item, ItemKind, Op, Param, ParamKind, Record, RecordUnit, Ret,
    Site, Span, Symbol, SymbolId,
};
use crate::test_support::build;
use crate::values::{Code, Values, undefined};

/// A piece of code.
#[derive(Clone)]
enum P {
    Text(&'static str),
    /// A name of the program or of `k.mjs` as it is.
    Name(&'static str),
    /// An item as a function value.
    Value(&'static str),
    Call(Call),
    /// A function with these parameters around a block.
    Fn(&'static str, Vec<P>),
}

#[derive(Clone)]
struct Call {
    to: To,
    args: Vec<(P, Vec<K>)>,
    tail: bool,
}

#[derive(Clone)]
enum To {
    Item(&'static str),
    /// A value, by its name.
    Value(&'static str, Vec<K>),
    /// `k.mjs`: whether it waits, and the arguments that it calls.
    Js(&'static str, bool, Vec<(u32, u32)>),
}

/// What is known of a value.
#[derive(Clone)]
enum K {
    Param(u32),
    Func(u32),
    Item(&'static str),
    Data,
}

use P::{Name, Text, Value};

fn call(to: To, args: Vec<(P, Vec<K>)>) -> P {
    P::Call(Call {
        to,
        args,
        tail: false,
    })
}

fn tail(to: To, args: Vec<(P, Vec<K>)>) -> P {
    P::Call(Call {
        to,
        args,
        tail: true,
    })
}

/// A call of the kernel that waits.
fn wait() -> P {
    call(To::Js("wait", true, Vec::new()), Vec::new())
}

fn plain(text: &'static str) -> (P, Vec<K>) {
    (Text(text), Vec::new())
}

/// The program `app` while it is made.
#[derive(Default)]
struct Builder {
    symbols: Vec<Symbol>,
    /// The place of each symbol in `symbols`.
    ids: BTreeMap<Symbol, usize>,
    body: Body,
    text: String,
    func: u32,
    depth: u32,
}

impl Builder {
    fn symbol(&mut self, symbol: Symbol) -> SymbolId {
        let at = self.ids.get(&symbol).copied();
        let at = at.unwrap_or_else(|| {
            let at = self.symbols.len();
            self.ids.insert(symbol.clone(), at);
            self.symbols.push(symbol);
            at
        });
        SymbolId(u32::try_from(at).unwrap())
    }

    fn item(&mut self, name: &str) -> SymbolId {
        self.symbol(Symbol::Item(name.into()))
    }

    fn js(&mut self, name: &str) -> SymbolId {
        self.symbol(Symbol::Foreign {
            module: "app".into(),
            file: "./k.mjs".into(),
            name: name.into(),
        })
    }

    fn at(&self) -> u32 {
        u32::try_from(self.body.ops.len()).unwrap()
    }

    fn text(&mut self, text: &str) {
        let start = u32::try_from(self.text.len()).unwrap();
        self.text.push_str(text);
        let end = u32::try_from(self.text.len()).unwrap();
        self.body.ops.push(Op::Text { start, end });
    }

    fn atoms(&mut self, known: &[K]) -> Vec<Atom> {
        known
            .iter()
            .map(|k| match k {
                K::Param(n) => Atom::Param(*n),
                K::Func(n) => Atom::Func(*n),
                K::Item(name) => Atom::Item(self.item(name)),
                K::Data => Atom::Data,
            })
            .collect()
    }

    fn pieces(&mut self, pieces: &[P]) {
        for piece in pieces {
            match piece {
                Text(text) => self.text(text),
                Name(name) => {
                    let id = if name.contains('$') {
                        self.item(name)
                    } else {
                        self.js(name)
                    };
                    self.body.ops.push(Op::Sym(id));
                }
                Value(name) => {
                    let id = self.item(name);
                    self.body.ops.push(Op::FnValue(id));
                }
                P::Call(call) => self.call(call),
                P::Fn(params, body) => {
                    let n = self.body.funcs.len();
                    self.body.funcs.push(Func::default());
                    self.body.ops.push(Op::Func(u32::try_from(n).unwrap()));
                    self.function(n, params, body);
                }
            }
        }
    }

    fn function(&mut self, n: usize, params: &str, body: &[P]) {
        let outer = self.func;
        self.func = u32::try_from(n).unwrap();
        let start = self.at();
        self.text(params);
        let mid = self.at();
        self.pieces(body);
        let end = self.at();
        self.func = outer;
        self.body.funcs[n] = Func {
            arity: u32::try_from(params.split(',').filter(|p| !p.is_empty()).count()).unwrap(),
            params: Span { start, end: mid },
            body: Span { start: mid, end },
            concise: false,
            temp: false,
            indent: u32::from(n > 0),
            end,
        };
    }

    fn call(&mut self, call: &Call) {
        let n = self.body.sites.len();
        self.body.ops.push(Op::Site(u32::try_from(n).unwrap()));
        let callee = match &call.to {
            To::Item(name) => Callee::Direct(self.item(name)),
            To::Value(_, known) => Callee::Indirect(self.atoms(known)),
            To::Js(name, waits, calls) => Callee::Js {
                callee: self.js(name),
                waits: *waits,
                calls: calls.clone(),
            },
        };
        self.body.sites.push(Site {
            func: self.func,
            callee,
            callee_ops: Span::default(),
            args: Vec::new(),
            tail: call.tail,
            unused: false,
            prec: prec::ANY,
            depth: self.depth,
            end: 0,
        });
        let start = self.at();
        if let To::Value(name, _) = &call.to {
            self.text(name);
        }
        let callee_ops = Span {
            start,
            end: self.at(),
        };
        let outer = self.depth;
        let temps = u32::try_from(call.args.len()).unwrap();
        self.depth = outer.checked_add(temps).unwrap();
        let mut args = Vec::new();
        for (code, known) in &call.args {
            let start = self.at();
            self.pieces(std::slice::from_ref(code));
            let known = self.atoms(known);
            args.push(Arg {
                ops: Span {
                    start,
                    end: self.at(),
                },
                atom: !matches!(code, P::Call(_) | P::Fn(..)),
                known,
            });
        }
        self.depth = outer;
        let end = self.at();
        let site = &mut self.body.sites[n];
        site.callee_ops = callee_ops;
        site.args = args;
        site.end = end;
    }
}

/// The record of `app`.
struct App {
    builder: Builder,
    items: Vec<Item>,
}

impl App {
    fn new() -> Self {
        Self {
            builder: Builder::default(),
            items: Vec::new(),
        }
    }

    fn finish(&mut self) -> Body {
        let mut body = std::mem::take(&mut self.builder.body);
        body.text = std::mem::take(&mut self.builder.text).into();
        body
    }

    fn add(&mut self, name: &str, kind: ItemKind, params: usize, body: Body) -> &mut Item {
        self.items.push(Item {
            name: name.into(),
            home: None,
            kind,
            params: vec![
                Param {
                    kind: ParamKind::Plain,
                    release: false,
                };
                params
            ],
            ret: Ret::Uniform,
            entry: Some("src/main.cheby:1:4".into()),
            makes_handles: false,
            body,
            counted: None,
        });
        self.items.last_mut().unwrap()
    }

    /// A function, whose parameters are separated by `, `.
    fn function(&mut self, name: &str, params: &str, pieces: &[P]) -> &mut Item {
        self.builder.body.funcs.push(Func::default());
        self.builder.function(0, params, pieces);
        let arity = self.builder.body.funcs[0].arity;
        let body = self.finish();
        self.add(
            name,
            ItemKind::Function,
            usize::try_from(arity).unwrap(),
            body,
        )
    }

    /// As [`Self::function`], and the function puts `known` into data.
    fn escaping(&mut self, name: &str, params: &str, pieces: &[P], known: &[K]) {
        let atoms = self.builder.atoms(known);
        self.function(name, params, pieces).body.escapes = atoms;
    }

    fn value(&mut self, name: &str, pieces: &[P]) -> &mut Item {
        self.builder.body.funcs.push(Func::default());
        self.builder.pieces(pieces);
        let body = self.finish();
        self.add(name, ItemKind::Value, 0, body)
    }

    fn record(self, module: &str) -> Record {
        Record {
            unit: RecordUnit::Code,
            module: module.into(),
            source: Some("src/main.cheby".into()),
            symbols: self.builder.symbols,
            items: self.items,
        }
    }
}

fn targets() -> Targets {
    let files = BTreeMap::from([("./k.mjs".to_owned(), Target::File("app/k.mjs".to_owned()))]);
    Targets(BTreeMap::from([("app".to_owned(), files)]))
}

fn main_of<'a>(records: &[&'a Record], maps: bool) -> Linked<'a> {
    let entry = Entry::Main {
        item: "app$main",
        program: "app",
    };
    link(records, &entry, maps).unwrap()
}

fn files(linked: &Linked<'_>) -> BTreeMap<String, OutFile> {
    let sources = |_: &str| None;
    let files = linked.directory(&targets(), Maps::None, &sources).unwrap();
    files.into_iter().map(|f| (f.path.clone(), f)).collect()
}

/// The file of the module `app` in a build of `app`.
fn text_of(app: App) -> String {
    let record = app.record("app");
    let linked = main_of(&[&record], false);
    files(&linked)["app/main.cheby.mjs"].text.clone()
}

/// The names that the file `text` defines as functions, with `*` for a
/// generator.
fn defined(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.strip_prefix("export ").unwrap_or(line))
        .filter_map(|line| {
            let (star, rest) = match line.strip_prefix("function* ") {
                Some(rest) => ("*", rest),
                None => ("", line.strip_prefix("function ")?),
            };
            let (name, _) = rest.split_once('(')?;
            Some(format!("{name}{star}"))
        })
        .collect()
}

// Which functions wait

/// `app$each` calls its parameter.
fn each(app: &mut App) {
    app.function(
        "app$each",
        "x, f",
        &[
            Text("\n  return "),
            tail(To::Value("f", vec![K::Param(1)]), vec![plain("x")]),
            Text(";"),
        ],
    );
}

fn waiter() -> P {
    P::Fn("x", vec![Text("\n    return "), wait(), Text(";")])
}

fn counter() -> P {
    P::Fn("x", vec![Text("\n    return x;")])
}

fn calls_each(app: &mut App, functions: &[P]) {
    let mut pieces = Vec::new();
    for (n, f) in (1_u32..).zip(functions) {
        pieces.push(Text("\n  "));
        pieces.push(call(
            To::Item("app$each"),
            vec![plain("1"), (f.clone(), vec![K::Func(n)])],
        ));
        pieces.push(Text(";"));
    }
    app.function("app$main", "", &pieces);
}

#[test]
fn a_function_that_waits_has_one_variant() {
    let mut app = App::new();
    app.function("app$f", "", &[Text("\n  return "), wait(), Text(";")]);
    app.function(
        "app$main",
        "",
        &[
            Text("\n  return "),
            tail(To::Item("app$f"), vec![]),
            Text(";"),
        ],
    );
    assert_eq!(defined(&text_of(app)), ["app$f$s*", "app$main$s*"]);
}

// @decisions: D-2309
#[test]
fn only_the_variants_that_are_used_are_written() {
    let variants = |functions: &[P]| {
        let mut app = App::new();
        each(&mut app);
        calls_each(&mut app, functions);
        defined(&text_of(app))
    };
    assert_eq!(variants(&[counter()]), ["app$each", "app$main"]);
    assert_eq!(variants(&[waiter()]), ["app$each$s*", "app$main$s*"]);
    assert_eq!(
        variants(&[counter(), waiter()]),
        ["app$each", "app$each$s*", "app$main$s*"]
    );
}

#[test]
fn a_call_out_of_data_waits_for_an_escaped_function_of_its_arity() {
    let program = |args: Vec<(P, Vec<K>)>| {
        let mut app = App::new();
        app.escaping(
            "app$make",
            "",
            &[Text("\n  return new Box("), waiter(), Text(");")],
            &[K::Func(1)],
        );
        app.function(
            "app$main",
            "box",
            &[
                Text("\n  "),
                call(To::Item("app$make"), vec![]),
                Text(";\n  return "),
                tail(To::Value("box.f0", vec![K::Data]), args),
                Text(";"),
            ],
        );
        defined(&text_of(app))
    };
    assert_eq!(program(vec![plain("1")]), ["app$make", "app$main$s*"]);
    assert_eq!(
        program(vec![plain("1"), plain("2")]),
        ["app$make", "app$main"]
    );
}

#[test]
fn a_static_dictionary_tells_what_it_holds() {
    let mut app = App::new();
    app.function("app$quick", "x", &[Text("\n  return x;")]);
    app.function("app$slow", "x", &[Text("\n  return "), wait(), Text(";")]);
    for (name, f) in [("app$quick$d", "app$quick"), ("app$slow$d", "app$slow")] {
        let holds = app.builder.atoms(&[K::Item(f)]);
        app.value(name, &[Text("{ show: "), Value(f), Text(" }")])
            .body
            .holds = holds;
    }
    app.function(
        "app$show",
        "d, x",
        &[
            Text("\n  return "),
            tail(To::Value("d.show", vec![K::Param(0)]), vec![plain("x")]),
            Text(";"),
        ],
    );
    let mut pieces = Vec::new();
    for d in ["app$quick$d", "app$slow$d"] {
        pieces.push(Text("\n  "));
        pieces.push(call(
            To::Item("app$show"),
            vec![(Name(d), vec![K::Item(d)]), plain("1")],
        ));
        pieces.push(Text(";"));
    }
    app.function("app$main", "", &pieces);
    let text = text_of(app);
    assert_eq!(
        defined(&text),
        [
            "app$quick",
            "app$slow$s*",
            "app$show",
            "app$show$s*",
            "app$main$s*"
        ]
    );
    assert!(text.contains("\n  app$show(app$quick$d, 1);"), "{text}");
    assert!(
        text.contains("\n  yield* app$show$s(app$slow$d, 1);"),
        "{text}"
    );
    assert!(text.contains("app$slow$s.g = app$slow$s;"), "{text}");
}

// Tail calls

/// Functions that call each other in tail position, in a circle.
fn circle(names: &[&'static str]) -> App {
    let mut app = App::new();
    for (name, next) in names.iter().zip(names.iter().cycle().skip(1)) {
        app.function(
            name,
            "n",
            &[
                Text("\n  if (n === 0) return \""),
                Text(name),
                Text("\";\n  return "),
                tail(To::Item(next), vec![plain("n - 1")]),
                Text(";"),
            ],
        );
    }
    app
}

#[test]
fn one_call_of_a_circle_bounces() {
    let mut app = circle(&["app$a", "app$b", "app$c"]);
    app.function(
        "app$main",
        "",
        &[
            Text("\n  console.log("),
            call(To::Item("app$a"), vec![plain("1000000")]),
            Text(");"),
        ],
    );
    let record = app.record("app");
    let linked = main_of(&[&record], false);
    let text = &files(&linked)["app/main.cheby.mjs"].text;
    assert_eq!(text.matches("$tail1(").count(), 1, "{text}");
    assert_eq!(text.matches("$bounce()").count(), 1, "{text}");
    assert_eq!(run(&linked, "main.mjs", ""), "app$b\n");
}

#[test]
fn a_chain_of_tail_calls_is_plain() {
    let mut app = App::new();
    app.function("app$a", "n", &[Text("\n  return n;")]);
    for (name, next) in [("app$b", "app$a"), ("app$main", "app$b")] {
        app.function(
            name,
            "",
            &[
                Text("\n  return "),
                tail(To::Item(next), vec![plain("1")]),
                Text(";"),
            ],
        );
    }
    let text = text_of(app);
    assert!(!text.contains("$tail"), "{text}");
    assert!(!text.contains("$T"), "{text}");
    assert!(!text.contains("$positions"), "{text}");
}

#[test]
fn a_function_value_that_calls_itself_bounces() {
    let mut app = App::new();
    let body = vec![
        Text("\n    if (n === 0) return \"done\";\n    return "),
        tail(To::Value("go", vec![K::Func(1)]), vec![plain("n - 1")]),
        Text(";"),
    ];
    app.function(
        "app$main",
        "",
        &[
            Text("\n  const go = "),
            P::Fn("n", body),
            Text(";\n  console.log("),
            call(To::Value("go", vec![K::Func(1)]), vec![plain("1000000")]),
            Text(");"),
        ],
    );
    let record = app.record("app");
    let linked = main_of(&[&record], false);
    assert_eq!(run(&linked, "main.mjs", ""), "done\n");
}

#[test]
fn a_circle_through_a_parameter_bounces() {
    // app$apply(f, n) calls f(n), which calls app$apply(f, n - 1).
    let mut app = App::new();
    app.function(
        "app$apply",
        "f, n",
        &[
            Text("\n  return "),
            tail(To::Value("f", vec![K::Param(0)]), vec![plain("n")]),
            Text(";"),
        ],
    );
    app.function(
        "app$step",
        "n",
        &[
            Text("\n  if (n === 0) return \"done\";\n  return "),
            tail(
                To::Item("app$apply"),
                vec![
                    (Value("app$step"), vec![K::Item("app$step")]),
                    plain("n - 1"),
                ],
            ),
            Text(";"),
        ],
    );
    app.function(
        "app$main",
        "",
        &[
            Text("\n  console.log("),
            call(To::Item("app$step"), vec![plain("1000000")]),
            Text(");"),
        ],
    );
    let record = app.record("app");
    let linked = main_of(&[&record], false);
    let text = &files(&linked)["app/main.cheby.mjs"].text;
    assert_eq!(text.matches("return $tail").count(), 1, "{text}");
    assert_eq!(run(&linked, "main.mjs", ""), "done\n");
}

// Rendering

// @decisions: D-2309
#[test]
fn a_call_asks_only_when_the_function_is_not_known() {
    let program = |known: Vec<K>| {
        let mut app = App::new();
        app.function(
            "app$main",
            "",
            &[
                Text("\n  const slow = "),
                waiter(),
                Text(";\n  const quick = "),
                counter(),
                Text(";\n  const f = pick(slow, quick);\n  "),
                call(To::Value("f", known), vec![plain("1")]),
                Text(";"),
            ],
        );
        text_of(app)
    };
    let text = program(vec![K::Func(1)]);
    assert!(text.contains("\n  yield* f(1);"), "{text}");
    let text = program(vec![K::Func(2)]);
    assert!(text.contains("\n  f(1);"), "{text}");
    let text = program(vec![K::Func(1), K::Func(2)]);
    assert!(
        text.contains("\n  f.g === undefined ? f(1) : yield* f.g(1);"),
        "{text}"
    );
}

// @decisions: D-2309
#[test]
fn the_forms_of_a_call_that_waits() {
    let mut app = App::new();
    each(&mut app);
    app.function(
        "app$main",
        "",
        &[
            Text("\n  const a = "),
            wait(),
            Text(";\n  const f = "),
            waiter(),
            Text(";\n  const b = "),
            call(
                To::Item("app$each"),
                vec![(wait(), vec![]), (Text("f"), vec![K::Func(1)])],
            ),
            Text(";\n  const c = "),
            call(
                To::Js("twice", false, vec![(0, 1)]),
                vec![(Text("f"), vec![K::Func(1)])],
            ),
            Text(";\n  return [a, b, c];"),
        ],
    );
    let text = text_of(app);
    assert_eq!(
        text,
        r#"import { $g } from "../runtime-js/gen.mjs";
import { $P } from "../runtime-js/rt.mjs";
import { twice$s as app$$js$twice$s, wait as app$$js$wait } from "./k.mjs";

function* app$each$s(x, f) {
  return f.g === undefined ? f(x) : yield* f.g(x);
}

export function* app$main$s() {
  let $r;
  const a = ($r = app$$js$wait()) === $P ? yield : $r;
  const f = $g(function* (x) {
    let $r;
    return ($r = app$$js$wait()) === $P ? yield : $r;
  });
  const b = yield* app$each$s(($r = app$$js$wait()) === $P ? yield : $r, f);
  const c = yield* app$$js$twice$s(f);
  return [a, b, c];
}
app$main$s.g = app$main$s;
"#
    );
}

#[test]
fn an_adapter_takes_and_returns_boxes() {
    let mut app = App::new();
    let half = app.function("app$half", "x", &[Text("\n  return x / 2;")]);
    half.params[0].kind = ParamKind::Unboxed;
    half.ret = Ret::Float;
    app.function(
        "app$main",
        "",
        &[
            Text("\n  console.log("),
            Value("app$half"),
            Text("({ v: 5 }));"),
        ],
    );
    let record = app.record("app");
    let linked = main_of(&[&record], false);
    let text = &files(&linked)["app/main.cheby.mjs"].text;
    assert!(
        text.contains("function app$half$v(a0) {\n  return new $Float(app$half(a0.v));\n}"),
        "{text}"
    );
    assert_eq!(run(&linked, "main.mjs", ""), "$Float { v: 2.5 }\n");
}

#[test]
fn counts_are_written_only_for_a_program_with_handles() {
    let program = |makes: bool| {
        let mut app = App::new();
        app.builder.body.funcs.push(Func::default());
        app.builder.function(0, "", &[Text("\n  counted();")]);
        let counted = app.finish();
        let main = app.function("app$main", "", &[Text("\n  plain();")]);
        main.counted = Some(counted);
        main.makes_handles = makes;
        text_of(app)
    };
    assert!(program(false).contains("plain();"));
    assert!(program(true).contains("counted();"));
}

// Files

/// What the program `source` becomes in files, without the runtime's.
fn generated(source: &str) -> String {
    let built = build(&[("", source)], false, true);
    let records: Vec<&Record> = built.records.iter().collect();
    // The driver evaluates the constants. Their values do not matter here.
    let mut constants = Values::new("app");
    for name in undefined(&records, &[&built.main]) {
        let mut code = Code::default();
        code.push("undefined");
        constants.add(name, code);
    }
    let constants = constants.finish();
    let records: Vec<&Record> = records.into_iter().chain([&constants]).collect();
    let entry = Entry::Main {
        item: &built.main,
        program: "app",
    };
    let linked = link(&records, &entry, true).unwrap();
    let repo = repo();
    let embedded = |place: &str| std::fs::read_to_string(repo.join(place)).ok();
    let targets = linked.load(&mut Files::new(&embedded)).unwrap();
    let files = linked
        .directory(&targets, Maps::Linked, &|_| Some(""))
        .unwrap();
    for file in &files {
        let linked = file.text.contains("sourceMappingURL");
        assert_eq!(file.map.is_some(), linked, "{}", file.path);
        assert_eq!(linked, file.path.ends_with(".cheby.mjs"), "{}", file.path);
    }
    files.into_iter().map(|f| f.text).collect()
}

// @decisions: D-2311
#[test]
fn a_program_without_handles_counts_nothing() {
    let hello = "import std::io\n\nfn main() { io::println(\"hello\") }\n";
    let pure = r#"
import std::bigint
import std::io
import std::list
import std::map
import std::string

type Tree {
  Leaf,
  Node(Tree, Int, Tree),
}

fn insert(tree: Tree, key: Int) -> Tree {
  case tree {
    Leaf => Node(Leaf, key, Leaf)
    Node(left, k, right) when key < k => Node(insert(left, key), k, right)
    Node(left, k, right) => Node(left, k, insert(right, key))
  }
}

fn size(tree: Tree) -> Int {
  case tree {
    Leaf => 0
    Node(left, _, right) => size(left) + 1 + size(right)
  }
}

fn main() {
  let xs = list::map(list::range(0, 9), fn(x) { x * 2 })
  let tree = list::fold(xs, Leaf, insert)
  let counts = map::upsert(map::new(), "a", fn(_) { size(tree) })
  let words = list::sort(string::split("b a", " "))
  let big = bigint::pow(bigint::from_int(2), 100)
  io::eprintln("{counts:?} {words:?} {big}")
}
"#;
    for source in [hello, pure] {
        let text = generated(source);
        assert!(!text.contains("$dup") && !text.contains("$drop"), "{text}");
    }
}

// @decisions: D-2311
#[test]
fn a_program_with_a_handle_of_any_kind_is_counted() {
    for (import, code) in [
        ("channel", "channel::new::<Int>(0)"),
        ("fiber", "fiber::scope(fn(_) { 1 })"),
        ("context", "context::capture()"),
        ("digest", "digest::new(digest::Sha256)"),
    ] {
        let source = format!(
            "import std::{import}\nimport std::list\n\n\
             fn main() {{\n  let made = {code}\n  let _ = list::length([made, made])\n}}\n"
        );
        let text = generated(&source);
        assert!(text.contains("$dup("), "{import}: {text}");
    }
}

/// Two modules: `app::shapes` has a value that needs a later one.
fn two_modules() -> (Record, Record) {
    let mut shapes = App::new();
    shapes.value(
        "app$shapes$all",
        &[Text("["), Name("app$shapes$one"), Text("]")],
    );
    shapes.value("app$shapes$one", &[Text("1")]);
    shapes.value("app$shapes$unused", &[Text("2")]);
    let body = Body::from_text("class app$shapes$Box {}");
    shapes.add("app$shapes$Box", ItemKind::Code, 0, body);
    let mut main = App::new();
    main.function(
        "app$main",
        "",
        &[
            Text("\n  console.log("),
            Name("app$shapes$all"),
            Text(", new "),
            Name("app$shapes$Box"),
            Text("());"),
        ],
    );
    (shapes.record("app::shapes"), main.record("app"))
}

// @decisions: D-2253, D-2254
#[test]
fn a_file_exports_what_others_use_and_orders_its_values() {
    let (shapes, main) = two_modules();
    let linked = main_of(&[&main, &shapes], false);
    let files = files(&linked);
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        [
            "app/main.cheby.mjs",
            "app/shapes.cheby.mjs",
            "main.mjs",
            "program.mjs"
        ]
    );
    assert_eq!(
        files["app/shapes.cheby.mjs"].text,
        "const app$shapes$one = 1;\n\n\
         export const app$shapes$all = [app$shapes$one];\n\n\
         export class app$shapes$Box {}\n"
    );
    assert_eq!(
        files["program.mjs"].text,
        "import { app$main } from \"./app/main.cheby.mjs\";\n\
         import { start as $start } from \"./runtime-js/program.mjs\";\n\n\
         export const run = (options) => $start(app$main, options, \"app\");\n"
    );
    assert_eq!(run(&linked, "main.mjs", ""), "[ 1 ] app$shapes$Box {}\n");
}

#[test]
fn an_item_goes_to_the_file_of_its_home() {
    let place = |home: &str| {
        let mut app = App::new();
        app.value("app$desc", &[Text("1")]).home = Some(home.into());
        app.function(
            "app$main",
            "",
            &[Text("\n  return "), Name("app$desc"), Text(";")],
        );
        let record = app.record("app");
        let files = files(&main_of(&[&record], false));
        let defines = |f: &&OutFile| f.text.contains("const app$desc = 1;");
        files.values().find(defines).unwrap().path.clone()
    };
    assert_eq!(place("std::list"), "std/list.cheby.mjs");
    assert_eq!(place(""), "app/main.cheby.mjs");
}

#[test]
fn a_flat_text_has_its_values_in_the_order_of_their_use() {
    let (shapes, main) = two_modules();
    let linked = main_of(&[&main, &shapes], false);
    let Flat {
        text, imports, run, ..
    } = linked.flat(&targets(), &|_| None).unwrap();
    assert!(
        !text.contains("import ") && !text.contains("export "),
        "{text}"
    );
    let at = |name: &str| text.find(name).unwrap();
    assert!(at("const app$shapes$one") < at("const app$shapes$all"));
    assert_eq!(run, "run");
    let imports: Vec<_> = imports
        .iter()
        .map(|i| match &i.what {
            What::Name(name) => format!("{name} as {}", i.local),
            What::All => i.local.clone(),
        })
        .collect();
    assert_eq!(imports, ["start as $start"]);
}

#[test]
fn the_order_of_the_records_decides_nothing_but_the_order_in_files() {
    let (shapes, main) = two_modules();
    let one = files(&main_of(&[&main, &shapes], false));
    let other = files(&main_of(&[&shapes, &main], false));
    assert_eq!(one, other);
}

#[test]
fn a_name_that_nothing_defines_is_an_error() {
    let mut app = App::new();
    app.function("app$main", "", &[Text("\n  "), Name("app$gone"), Text(";")]);
    let record = app.record("app");
    let entry = Entry::Main {
        item: "app$main",
        program: "app",
    };
    let error = link(&[&record], &entry, false).unwrap_err();
    assert!(error.to_string().contains("app$gone"), "{error}");
}

#[test]
fn a_source_map_counts_utf16_units() {
    let mut app = App::new();
    let main = app.function("app$main", "", &[Text("\n  \"\u{1F600}\"; f();")]);
    // The mark is before `f`, and the source has the character before it too.
    let text = main.body.text.clone();
    let at = u32::try_from(text.find("f()").unwrap()).unwrap();
    let end = u32::try_from(text.len()).unwrap();
    main.body.ops = vec![
        Op::Text { start: 0, end: at },
        Op::At { line: 2, column: 5 },
        Op::Text { start: at, end },
    ];
    main.body.funcs[0] = Func {
        params: Span::default(),
        body: Span { start: 0, end: 3 },
        end: 3,
        ..Func::default()
    };
    let record = app.record("app");
    let linked = main_of(&[&record], true);
    let source = "fn main() {\n \u{1F600} f()\n}\n";
    let files = linked
        .directory(&targets(), Maps::Linked, &|_| Some(source))
        .unwrap();
    let file = files
        .iter()
        .find(|f| f.path == "app/main.cheby.mjs")
        .unwrap();
    assert!(
        file.text
            .ends_with("//# sourceMappingURL=main.cheby.mjs.map\n"),
        "{}",
        file.text
    );
    let map = oxc_sourcemap::SourceMap::from_json_string(file.map.as_ref().unwrap()).unwrap();
    assert_eq!(map.get_source_content(0), Some(source));
    let tokens: Vec<_> = map
        .get_tokens()
        .map(|t| {
            let to = (t.get_dst_line(), t.get_dst_col());
            (to, (t.get_src_line(), t.get_src_col()))
        })
        .collect();
    assert!(tokens.contains(&((1, 8), (1, 5))), "{tokens:?}");
}

// @decisions: D-2315
#[test]
fn tests_are_a_table_by_id() {
    let mut app = App::new();
    app.function("app$t0", "", &[Text("\n  return 5;")]);
    app.function("app$t1", "", &[Text("\n  return "), wait(), Text(";")]);
    let mut record = app.record("app");
    record.unit = RecordUnit::Tests;
    let tests = [
        ("app/one".to_owned(), "app$t0".to_owned()),
        ("app/two".to_owned(), "app$t1".to_owned()),
    ];
    let linked = link(&[&record], &Entry::Tests(&tests), false).unwrap();
    let files = files(&linked);
    assert_eq!(
        files["tests.mjs"].text,
        "import { app$t0, app$t1$s } from \"./app/main.test.cheby.mjs\";\n\n\
         export const tests = [\n  [\"app/one\", app$t0],\n  [\"app/two\", app$t1$s],\n];\n"
    );
    let code = "import { tests } from \"./tests.mjs\";\n\
                const it = tests[1][1].g();\n\
                it.next();\n\
                console.log(tests[0][1](), it.next(7).value);\n";
    assert_eq!(run(&linked, "go.mjs", code), "5 7\n");
}

/// A program from source: fibers, a channel, and tail calls through a function
/// value.
const FIBERS: &str = r#"
import std::channel
import std::fiber
import std::io

const limit: Int = 3

fn main() {
  let result = fiber::scope(fn(scope) {
    let (tx, rx) = channel::new::<Int>(0)
    fiber::spawn(scope, fn() { send_all(tx, limit) })
    let assert Ok(a) = channel::receive(rx)
    let assert Ok(b) = channel::receive(rx)
    let assert Ok(c) = channel::receive(rx)
    a * 100 + b * 10 + c
  })
  let assert Ok(sum) = result
  let is_even = even(1_000_001, odd)
  io::println("sum {sum}, even {is_even}")
}

fn send_all(tx: channel::Sender<Int>, n: Int) {
  case n {
    0 => Nil
    _ => {
      let assert Ok(_) = channel::send(tx, n)
      send_all(tx, n - 1)
    }
  }
}

fn even(n: Int, next: fn(Int) -> Bool) -> Bool {
  case n {
    0 => True
    _ => next(n - 1)
  }
}

fn odd(n: Int) -> Bool {
  case n {
    0 => False
    _ => even(n - 1, odd)
  }
}
"#;

#[test]
fn a_program_from_source_runs_in_files_and_in_a_bundle() {
    let repo = repo();
    let built = build(&[("", FIBERS)], false, true);
    let mut values = Values::new("app");
    for (name, value) in &built.consts {
        let mut code = Code::default();
        code.push(value);
        values.add(name, code);
    }
    let values = values.finish();
    let records: Vec<&Record> = built.records.iter().chain([&values]).collect();
    let entry = Entry::Main {
        item: &built.main,
        program: "app",
    };
    let linked = link(&records, &entry, true).unwrap();
    let embedded = |place: &str| std::fs::read_to_string(repo.join(place)).ok();
    let mut hand_written = Files::new(&embedded);
    let targets = linked.load(&mut hand_written).unwrap();
    let dir = scratch();
    let write = |place: &str, text: &str| {
        let path = dir.join(place);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    for file in linked.directory(&targets, Maps::None, &|_| None).unwrap() {
        write(&file.path, &file.text);
    }
    for (place, _) in hand_written.iter() {
        if let Some(text) = hand_written.output(place) {
            write(place, &text);
        }
    }
    let flat = linked.flat(&targets, &|_| None).unwrap();
    let program = bundle::Program {
        text: &flat.text,
        map: flat.map.as_deref(),
        imports: flat.imports.clone(),
        run: flat.run,
    };
    for (place, minify) in [("plain.mjs", false), ("small.mjs", true)] {
        let options = bundle::Options { map: true, minify };
        let bundle = bundle::bundle(&mut hand_written, &program, options).unwrap();
        write(place, &bundle.text);
    }
    for place in ["main.mjs", "plain.mjs", "small.mjs"] {
        let out = node(&dir.join(place));
        assert_eq!(out, "sum 321, even False\n", "{place}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Writes the program beside the repository's runtime, with `code` in the file
/// `main` unless it is empty, and gives what that file prints under node.
fn run(linked: &Linked<'_>, main: &str, code: &str) -> String {
    let dir = scratch();
    for file in files(linked).into_values() {
        let path = dir.join(&file.path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, file.text).unwrap();
    }
    let runtime = dir.join("runtime-js");
    std::fs::create_dir_all(&runtime).unwrap();
    for entry in std::fs::read_dir(repo().join("runtime-js")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "mjs") {
            std::fs::copy(&path, runtime.join(path.file_name().unwrap())).unwrap();
        }
    }
    let kernels = "import { $P } from \"../runtime-js/rt.mjs\";\nexport const wait = () => $P;\n";
    std::fs::write(dir.join("app/k.mjs"), kernels).unwrap();
    if !code.is_empty() {
        std::fs::write(dir.join(main), code).unwrap();
    }
    let out = node(&dir.join(main));
    std::fs::remove_dir_all(&dir).unwrap();
    out
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A new directory of this test, which removes it when it passes.
fn scratch() -> PathBuf {
    let thread = std::thread::current();
    let name = thread.name().unwrap().replace("::", "-");
    let dir = std::env::temp_dir().join(format!("cheby-js-link-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What the module at `path` prints.
fn node(path: &Path) -> String {
    let out = Command::new("node").arg(path).output().unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{}: {error}", path.display());
    String::from_utf8(out.stdout).unwrap()
}
