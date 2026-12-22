//! Tests of `lenses` and the code-lens handler (plan §3.3, W12 C): the
//! interface, near-miss and provides lenses, their settings, the handler's
//! JSON, a read-only std document and a std checkout. Front end only, so
//! they run on Windows too (D-1516).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use cheby_driver::analysis::{Globals, ModuleView, Snapshot, StdBase};
use serde_json::{Value, json};

use super::{LensCommand, LensCx, lenses};
use crate::features::handlers::lens::{code_lens, command};
use crate::features::ide::checkout_tests::Checkout;
use crate::features::ide::hover::tests::{Temp, analyze};
use crate::features::{Analyzed, CancelToken, RequestCx};
use crate::server::{ClientCaps, Settings};
use crate::text::lines::PositionEncoding;
use crate::text::uri::path_to_uri;

/// A package `app` with `files` under `src/`, `main.cheby` open.
struct Pkg {
    temp: Temp,
    analyzed: Analyzed,
}

impl Pkg {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let temp = Temp::package(name, files);
        let open: Vec<(PathBuf, &str)> = files
            .iter()
            .filter(|(file, _)| *file == "main.cheby")
            .map(|(file, text)| (temp.src(file), *text))
            .collect();
        let analyzed = analyze(&temp.0, &open);
        Self { temp, analyzed }
    }

    /// The lenses of `src/<file>` with these settings, as `name: title`.
    fn lenses(&self, file: &str, interfaces: bool, provides: bool) -> Vec<String> {
        let snapshot = &*self.analyzed.snapshot;
        let file = snapshot
            .file_of(&self.temp.src(file))
            .expect("a file of the package");
        let view = snapshot.module_at(file).expect("a module");
        shown(&self.analyzed, view, interfaces, provides)
    }

    /// The handler's answer for `src/main.cheby` with `settings`.
    fn handler(&self, settings: &Settings) -> Value {
        let uri = path_to_uri(&self.temp.src("main.cheby")).unwrap();
        let params = json!({ "textDocument": { "uri": uri.as_str() } });
        let caps = ClientCaps::default();
        let cancel = CancelToken::new();
        let cx = RequestCx {
            settings,
            caps: &caps,
            encoding: PositionEncoding::Utf16,
            cancel: &cancel,
            std: &crate::features::stdlib::StdService::none(),
            uris: &crate::text::uri::UriMap::new(),
            constants: None,
            memory: crate::features::MemoryByRoot::new(),
            reports: None,
        };
        code_lens(&cx, &self.analyzed, params)
            .expect("an answer")
            .value
    }
}

/// The lenses of `view`, each as the text under its range, `: ` and its
/// title. Every lens runs `cheby.noop`.
fn shown(
    analyzed: &Analyzed,
    view: ModuleView<'_>,
    interfaces: bool,
    provides: bool,
) -> Vec<String> {
    let snapshot: &Snapshot = &analyzed.snapshot;
    let text = view
        .file()
        .and_then(|file| snapshot.source(file))
        .expect("a source")
        .text();
    let cx = LensCx {
        analyzed,
        view,
        interfaces,
        provides,
        client_commands: &[],
        root: Some(analyzed.snapshot.root()),
        memory: None,
    };
    lenses(&cx)
        .into_iter()
        .map(|lens| {
            assert_eq!(lens.command, LensCommand::Noop);
            let start = usize::try_from(lens.range.start()).unwrap();
            let end = usize::try_from(lens.range.end()).unwrap();
            let name = text.get(start..end).expect("a range of the text");
            format!("{name}: {}", lens.title)
        })
        .collect()
}

const POINT: &str = "//! Points.

import std::int

/// A point.
pub type Point {
  x: Int,
  y: Int,
}

pub fn show(p: Point) -> String {
  \"({p.x}, {p.y})\"
}

pub fn compare(a: Point, b: Point) -> Order {
  int::compare(a.x, b.x)
}

fn main() {
  let p = Point { x: 1, y: 2 }
  assert compare(p, p) == Equal
}
";

/// A generic type that satisfies `Show` when its parameter does (D-064).
const BOXED: &str = "//! Boxes.

/// A box.
pub type Box<T> {
  value: T,
}

pub fn show<T: Show>(b: Box<T>) -> String {
  \"{b.value}\"
}

fn main() {
  let b = Box { value: 1 }
  assert show(b) == \"1\"
}
";

/// Conditions on several parameters: each parameter once, its interfaces
/// joined by " + " and sorted, the parameters joined by "and" (G2-W12-C2).
#[test]
fn interface_lens_conditions() {
    let main = "//! Pairs.

import std::ops

/// A pair.
pub type Pair<A, B> {
  first: A,
  second: B,
}

pub fn show<A: ops::Compare + Show, B: Show>(p: Pair<A, B>) -> String {
  \"{p.first} {p.second}\"
}

fn main() {
  let p = Pair { first: 1, second: \"a\" }
  assert show(p) == \"1 a\"
}
";
    let pkg = Pkg::new("lens_conditions", &[("main.cheby", main)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, true),
        [
            "Pair: satisfies Show when A: Show + ops::Compare and B: Show",
            "show: makes Pair satisfy Show when A: Show + ops::Compare and B: Show",
        ]
    );
}

/// Each type with an interface gets one lens on its name, in item order,
/// titled by D-2154 with a condition (D-064); a type that satisfies
/// nothing, or only an empty interface (D-166), gets none.
#[test]
fn interface_lens_per_type() {
    let pkg = Pkg::new("lens_per_type", &[("main.cheby", POINT)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        ["Point: satisfies Show, ops::Compare"]
    );
    let pkg = Pkg::new("lens_when", &[("main.cheby", BOXED)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        ["Box: satisfies Show when T: Show"]
    );
}

/// A type with no interface, and one with only an empty one, get no lens
/// at all (plan W12, D-166).
#[test]
fn no_lens_without_interface() {
    let main = "//! Nothing satisfied.

/// Nothing to provide.
pub interface Marker {}

/// A tag.
pub type Tag {
  name: String,
}

/// A count.
pub type Count {
  n: Int,
}

fn main() {
  let tag = Tag { name: \"a\" }
  let count = Count { n: 1 }
  assert tag.name == \"a\" && count.n == 1
}
";
    let pkg = Pkg::new("lens_none", &[("main.cheby", main)]);
    assert_eq!(pkg.lenses("main.cheby", true, true), Vec::<String>::new());
}

/// More than four interfaces: four names, sorted, then "and N more"
/// (D-2154).
#[test]
fn interface_lens_cap() {
    let main = "//! Many interfaces.

/// A.
pub interface Ia {
  fn a(value: Self) -> Int
}

/// B.
pub interface Ib {
  fn b(value: Self) -> Int
}

/// C.
pub interface Ic {
  fn c(value: Self) -> Int
}

/// D.
pub interface Id {
  fn d(value: Self) -> Int
}

/// A thing with everything.
pub type Thing {
  n: Int,
}

pub fn a(t: Thing) -> Int {
  t.n
}

pub fn b(t: Thing) -> Int {
  t.n
}

pub fn c(t: Thing) -> Int {
  t.n
}

pub fn d(t: Thing) -> Int {
  t.n
}

pub fn show(t: Thing) -> String {
  \"{t.n}\"
}

fn main() {
  let t = Thing { n: 1 }
  assert a(t) + b(t) + c(t) + d(t) == 4
}
";
    let pkg = Pkg::new("lens_cap", &[("main.cheby", main)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        ["Thing: satisfies Ia, Ib, Ic, Id and 1 more"]
    );
}

/// The two-function `Sized` and a type with only `size` of it.
const SIZED: &str = "//! Sizes.

/// Something with a size and a width.
pub interface Sized {
  fn size(value: Self) -> Int
  fn width(value: Self) -> Int
}

/// A square.
pub type Square {
  side: Int,
}

pub fn size(s: Square) -> Int {
  s.side * s.side
}

pub fn show(s: Square) -> String {
  \"{s.side}\"
}

fn main() {
  assert size(Square { side: 2 }) == 4
}
";

/// A type with one function of a two-function interface missing gets a
/// second lens after its interface lens, on the same name (D-2150,
/// D-2154).
#[test]
fn near_miss_lens_shown() {
    let pkg = Pkg::new("lens_near_shown", &[("main.cheby", SIZED)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        [
            "Square: satisfies Show",
            "Square: almost Sized (missing width)"
        ]
    );
}

/// A type that satisfies `Show` and lacks two functions of a three-function
/// interface, and a type with only an empty interface, get no near-miss
/// lens (D-2150); the second gets no lens at all.
#[test]
fn near_miss_lens_absent() {
    let main = "//! No near miss.

/// Three functions.
pub interface Three {
  fn first(value: Self) -> Int
  fn second(value: Self) -> Int
  fn third(value: Self) -> Int
}

/// Nothing to provide.
pub interface Marker {}

/// Has `first` and `show`.
pub type A {
  n: Int,
}

/// Satisfies only the empty `Marker`.
pub type B {
  n: Int,
}

pub fn first(a: A) -> Int {
  a.n
}

pub fn show(a: A) -> String {
  \"{a.n}\"
}

fn main() {
  assert first(A { n: 1 }) == 1
}
";
    let pkg = Pkg::new("lens_near_absent", &[("main.cheby", main)]);
    assert_eq!(pkg.lenses("main.cheby", true, false), ["A: satisfies Show"]);
}

/// A type with a near miss and nothing satisfied gets the near-miss lens
/// alone.
#[test]
fn near_miss_lens_alone() {
    let main = SIZED.replace(
        "pub fn show(s: Square) -> String {\n  \"{s.side}\"\n}\n\n",
        "",
    );
    let pkg = Pkg::new("lens_near_alone", &[("main.cheby", &main)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        ["Square: almost Sized (missing width)"]
    );
}

/// One short reason for each kind of near miss (D-2154): `Missing`,
/// `LessVisible`, `Signature` and `Undetermined`, each read in the type's own
/// module.
#[test]
fn near_miss_lens_reasons() {
    let less = "//! A less visible `show`.

/// A point.
pub type P {
  x: Int,
}

fn show(p: P) -> String {
  \"{p.x}\"
}

pub fn one() -> Int {
  1
}
";
    let signature = "//! A `show` with another signature.

/// A point.
pub type Q {
  x: Int,
}

pub fn show(q: Q, n: Int) -> String {
  \"{q.x}{n}\"
}

pub fn one() -> Int {
  1
}
";
    let undetermined = "//! A `show` whose `U` nothing determines.

/// A box.
pub type R {
  x: Int,
}

pub fn show<U>(r: R) -> String {
  \"{r.x}\"
}

pub fn one() -> Int {
  1
}
";
    let main = "//! Root.

import app::less
import app::signature
import app::undetermined

fn main() {
  assert less::one() + signature::one() + undetermined::one() == 3
}
";
    let pkg = Pkg::new(
        "lens_reasons",
        &[
            ("main.cheby", main),
            ("sized.cheby", SIZED),
            ("less.cheby", less),
            ("signature.cheby", signature),
            ("undetermined.cheby", undetermined),
        ],
    );
    assert_eq!(
        pkg.lenses("sized.cheby", true, false),
        [
            "Square: satisfies Show",
            "Square: almost Sized (missing width)"
        ]
    );
    assert_eq!(
        pkg.lenses("less.cheby", true, false),
        ["P: almost Show (show is less visible)"]
    );
    assert_eq!(
        pkg.lenses("signature.cheby", true, false),
        ["Q: almost Show (show has another signature)"]
    );
    assert_eq!(
        pkg.lenses("undetermined.cheby", true, false),
        ["R: almost Show (nothing determines U of show)"]
    );
}

/// Three near misses, declared out of name order: two, sorted by name,
/// then "and 1 more" (D-2154).
#[test]
fn near_miss_lens_cap() {
    let main = "//! Three near misses.

/// A pair declared first.
pub interface Iz {
  fn z1(value: Self) -> Int
  fn z2(value: Self) -> Int
}

/// A pair declared second.
pub interface Ia {
  fn a1(value: Self) -> Int
  fn a2(value: Self) -> Int
}

/// A pair declared last.
pub interface Im {
  fn m1(value: Self) -> Int
  fn m2(value: Self) -> Int
}

/// Half of each.
pub type Half {
  n: Int,
}

pub fn z1(h: Half) -> Int {
  h.n
}

pub fn a1(h: Half) -> Int {
  h.n
}

pub fn m1(h: Half) -> Int {
  h.n
}

fn main() {
  let h = Half { n: 1 }
  assert z1(h) + a1(h) + m1(h) == 3
}
";
    let pkg = Pkg::new("lens_near_cap", &[("main.cheby", main)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        ["Half: almost Ia (missing a2), Im (missing m2) and 1 more"]
    );
}

/// A function declared before the type it makes satisfy two interfaces:
/// the package's `Pretty` and the builtin `Show`, which `provided_by`
/// lists first.
const ORDERED: &str = "//! A function before its type.

/// Something shown prettily.
pub interface Pretty {
  fn show(value: Self) -> String
}

pub fn show(p: Point) -> String {
  \"{p.x}\"
}

/// A point.
pub type Point {
  x: Int,
}

fn main() {
  assert show(Point { x: 1 }) == \"1\"
}
";

/// The provides lens names one type's interfaces sorted by name, as the
/// interface lens does (D-2154).
#[test]
fn provides_lens_sorted() {
    let pkg = Pkg::new("lens_provides_sorted", &[("main.cheby", ORDERED)]);
    assert_eq!(
        pkg.lenses("main.cheby", false, true),
        ["show: makes Point satisfy Pretty, Show"]
    );
}

/// Lenses come sorted by range start, then by provider order (plan
/// §1.3): the provides lens of a function declared before its type comes
/// before the type's interface lens, which a later provider gives.
#[test]
fn lenses_in_range_order() {
    let pkg = Pkg::new("lens_range_order", &[("main.cheby", ORDERED)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, true),
        [
            "show: makes Point satisfy Pretty, Show",
            "Point: satisfies Pretty, Show",
        ]
    );
}

/// A type declared twice gets one lens, on its first declaration, and so
/// does a function declared twice: the second declarations, which the
/// duplicate's error reports, get none.
#[test]
fn duplicate_declarations_one_lens() {
    let main = "//! Declared twice.

/// The first.
pub type Dup {
  a: Int,
}

/// The second.
pub type Dup {
  b: Int,
}

pub fn show(d: Dup) -> String {
  \"first\"
}

pub fn show(d: Dup) -> String {
  \"second\"
}

fn main() {
  Nil
}
";
    let pkg = Pkg::new("lens_duplicates", &[("main.cheby", main)]);
    let snapshot = &*pkg.analyzed.snapshot;
    let file = snapshot
        .file_of(&pkg.temp.src("main.cheby"))
        .expect("a file of the package");
    let view = snapshot.module_at(file).expect("a module");
    let cx = LensCx {
        analyzed: &pkg.analyzed,
        view,
        interfaces: true,
        provides: true,
        client_commands: &[],
        root: Some(snapshot.root()),
        memory: None,
    };
    let starts: Vec<(u32, String)> = lenses(&cx)
        .into_iter()
        .map(|lens| (lens.range.start(), lens.title))
        .collect();
    let first_dup = u32::try_from(main.find("Dup").unwrap()).unwrap();
    let first_show = u32::try_from(main.find("show").unwrap()).unwrap();
    assert_eq!(
        starts,
        [
            (first_dup, "satisfies Show".to_owned()),
            (first_show, "makes Dup satisfy Show".to_owned()),
        ]
    );
}

/// The provides lens shows only with `lenses.provides`, on each function that
/// makes a type satisfy an interface, and on no other (D-1376, D-2154).
#[test]
fn provides_only_with_setting() {
    let pkg = Pkg::new("lens_provides", &[("main.cheby", POINT)]);
    assert_eq!(
        pkg.lenses("main.cheby", true, false),
        ["Point: satisfies Show, ops::Compare"]
    );
    assert_eq!(
        pkg.lenses("main.cheby", true, true),
        [
            "Point: satisfies Show, ops::Compare",
            "show: makes Point satisfy Show",
            "compare: makes Point satisfy ops::Compare",
        ]
    );
    let pkg = Pkg::new("lens_provides_when", &[("main.cheby", BOXED)]);
    assert_eq!(
        pkg.lenses("main.cheby", false, true),
        ["show: makes Box satisfy Show when T: Show"]
    );
}

/// With `lenses.interfaces` off, neither the interface lens nor the near-miss
/// lens shows (D-1376).
#[test]
fn nothing_without_interfaces() {
    let pkg = Pkg::new("lens_interfaces_off", &[("main.cheby", SIZED)]);
    assert_eq!(pkg.lenses("main.cheby", false, false), Vec::<String>::new());
    assert_eq!(
        pkg.lenses("main.cheby", false, true),
        ["show: makes Square satisfy Show"]
    );
}

/// The handler answers `null` with `lenses.enable` off (D-1376), and otherwise
/// each lens with its range in protocol positions, `cheby.noop` with no
/// arguments, and no `data`, since lenses have no resolve (D-2149).
#[test]
fn handler_json() {
    let pkg = Pkg::new("lens_handler", &[("main.cheby", SIZED)]);
    let mut settings = Settings::default();
    assert_eq!(
        pkg.handler(&settings),
        json!([
            {
                "range": {
                    "start": { "line": 9, "character": 9 },
                    "end": { "line": 9, "character": 15 },
                },
                "command": { "title": "satisfies Show", "command": "cheby.noop" },
            },
            {
                "range": {
                    "start": { "line": 9, "character": 9 },
                    "end": { "line": 9, "character": 15 },
                },
                "command": { "title": "almost Sized (missing width)", "command": "cheby.noop" },
            },
        ])
    );
    settings.lenses.enable = false;
    assert_eq!(pkg.handler(&settings), Value::Null);
}

/// The std base's snapshot, which an opened std document reads (A §6.3),
/// built once for these tests.
fn std_base() -> &'static Analyzed {
    static BASE: OnceLock<(Arc<StdBase>, Analyzed)> = OnceLock::new();
    &BASE
        .get_or_init(|| {
            let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
            let analyzed = Analyzed::new(Arc::clone(base.snapshot()));
            (base, analyzed)
        })
        .1
}

/// A read-only std document gets the interface lenses a package file gets
/// (G2-Q7, D-2155), and no near-miss lens in any std module, since std is
/// not the session's own (D-2151).
#[test]
fn std_document_lenses() {
    let analyzed = std_base();
    let snapshot = &*analyzed.snapshot;
    let mut all = Vec::new();
    for view in snapshot.all_modules() {
        let Some(path) = view.path().map(ToString::to_string) else {
            continue;
        };
        if !path.starts_with("std::") || view.tree().is_none() {
            continue;
        }
        for lens in shown(analyzed, view, true, false) {
            all.push(format!("{path} {lens}"));
        }
    }
    assert!(
        all.iter().all(|lens| !lens.contains(": almost ")),
        "{all:#?}"
    );
    for expected in [
        "std::log Level: satisfies Show, ops::Compare",
        "std::ordered_set OrderedSet: satisfies Show when T: Show",
    ] {
        assert!(
            all.iter().any(|lens| lens == expected),
            "{expected}: {all:#?}"
        );
    }
}

/// In a std checkout std's modules are the session's own (D-1700), so a
/// type of std gets its near-miss lens too (D-2151).
#[test]
fn std_checkout_lenses() {
    let probe = "//! A probe of the lens tests: a type one function short.

/// Something with a size and a width.
pub interface Sized {
  fn size(value: Self) -> Int
  fn width(value: Self) -> Int
}

/// A square.
pub type Square {
  side: Int,
}

pub fn size(s: Square) -> Int {
  s.side * s.side
}

pub fn show(s: Square) -> String {
  \"{s.side}\"
}
";
    let checkout = Checkout::new("lenses");
    let analyzed = checkout.analyze(&[("std/probe_lens.cheby", probe)]);
    let snapshot = &*analyzed.snapshot;
    let file = snapshot
        .file_of(&checkout.at("std/probe_lens.cheby"))
        .expect("the probe");
    let view = snapshot.module_at(file).expect("a module");
    assert!(view.is_own());
    assert_eq!(
        shown(&analyzed, view, true, false),
        [
            "Square: satisfies Show",
            "Square: almost Sized (missing width)"
        ]
    );
}

/// A run lens's command is the client's command with one argument, the
/// command line and the folder it runs in, as plain paths in the
/// platform's form (D-1378, D-2167; G2 plan §1.9). A fact lens runs
/// `cheby.noop` with no arguments.
#[test]
fn run_lens_command_json() {
    let cwd = std::env::temp_dir().join("app");
    let argv: Vec<String> = ["cheby", "test", "--module", "app::a", "app::a \"t\""]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let run = command(
        "▶ Run test".to_owned(),
        LensCommand::Client {
            command: "cheby.runTest",
            argv: argv.clone(),
            cwd: cwd.clone(),
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&run).unwrap(),
        json!({
            "title": "▶ Run test",
            "command": "cheby.runTest",
            "arguments": [{ "command": argv, "cwd": cwd.to_str().unwrap() }],
        })
    );
    let noop = command("satisfies Show".to_owned(), LensCommand::Noop).unwrap();
    assert_eq!(
        serde_json::to_value(&noop).unwrap(),
        json!({ "title": "satisfies Show", "command": "cheby.noop" })
    );
}
