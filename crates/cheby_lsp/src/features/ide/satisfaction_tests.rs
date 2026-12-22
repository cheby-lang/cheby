//! Tests of `satisfaction` (plan §3.2, W12 A1): what a type satisfies and
//! nearly satisfies, what a function provides, and what satisfies an
//! interface. Each runs only the front end, so it runs on Windows too
//! (D-1516).

use std::path::PathBuf;
use std::sync::Arc;

use cheby_driver::analysis::{
    DefId, Generics, ItemSig, ModuleId, ModuleView, Namespace, Reason, Snapshot, Verdict, builtin,
    interface_fns, satisfies,
};

use super::{
    Near, NearKind, Satisfaction, compute, nameable, provided_by, reason_line, satisfaction,
    satisfiers,
};
use crate::features::ide::checkout_tests::Checkout;
use crate::features::ide::hover::tests::{Temp, analyze};
use crate::features::{Analyzed, CancelToken};

/// The module at `path`, such as `app::shapes` or `std::list`.
fn view<'s>(snapshot: &'s Snapshot, path: &str) -> ModuleView<'s> {
    snapshot
        .all_modules()
        .find(|m| m.path().is_some_and(|p| p.to_string() == path))
        .unwrap_or_else(|| panic!("the module {path}"))
}

/// The item `name` of the module at `path` in `ns`.
fn item(snapshot: &Snapshot, path: &str, ns: Namespace, name: &str) -> DefId {
    let module = view(snapshot, path);
    let name = snapshot
        .globals()
        .names
        .lookup(name)
        .expect("an interned name");
    let index = module
        .interface()
        .and_then(|iface| iface.lookup(ns, name))
        .unwrap_or_else(|| panic!("{name:?} in {path}"));
    DefId::new(module.id(), index)
}

/// The type `name` of the module at `path`.
fn ty(snapshot: &Snapshot, path: &str, name: &str) -> DefId {
    item(snapshot, path, Namespace::Type, name)
}

/// An item as `module::Name`, a builtin one by its name alone.
fn shown(snapshot: &Snapshot, def: DefId) -> String {
    let names = &snapshot.globals().names;
    let item = snapshot
        .interfaces()
        .get(def.module)
        .and_then(|iface| iface.item(def.index))
        .expect("an item");
    let name = names.get(item.name);
    if def.module == ModuleId::BUILTIN {
        return name.to_owned();
    }
    let path = &snapshot.table().get(def.module).expect("a module").path;
    format!("{path}::{name}")
}

/// The generics of the type `ty`.
fn generics_of(snapshot: &Snapshot, ty: DefId) -> Generics {
    let item = snapshot
        .interfaces()
        .get(ty.module)
        .and_then(|iface| iface.item(ty.index))
        .expect("an item");
    let ItemSig::Type(def) = &item.sig else {
        panic!("a type");
    };
    def.generics.clone()
}

/// The satisfied interfaces of `ty`, sorted, each with its conditions as
/// `when T: Show`.
fn satisfied(snapshot: &Snapshot, ty: DefId, found: &Satisfaction) -> Vec<String> {
    let names = &snapshot.globals().names;
    let generics = generics_of(snapshot, ty);
    let mut out: Vec<String> = found
        .satisfied
        .iter()
        .map(|s| {
            let when: Vec<String> = s
                .when
                .iter()
                .map(|&(param, bound)| {
                    let param = generics.params.get(param).expect("a parameter");
                    format!(
                        " when {}: {}",
                        names.get(param.name),
                        shown(snapshot, bound)
                    )
                })
                .collect();
            format!("{}{}", shown(snapshot, s.iface), when.concat())
        })
        .collect();
    out.sort();
    out
}

/// The near misses of `found`, sorted, as `Interface: kind`.
fn near(snapshot: &Snapshot, found: &Satisfaction) -> Vec<String> {
    let names = &snapshot.globals().names;
    let mut out: Vec<String> = found
        .near
        .iter()
        .map(|n| {
            let kind = match n.kind {
                NearKind::Missing { missing } => {
                    let item = snapshot
                        .interfaces()
                        .get(missing.module)
                        .and_then(|iface| iface.item(missing.index))
                        .expect("a function");
                    format!("missing {}", names.get(item.name))
                }
                NearKind::LessVisible => "less visible".to_owned(),
                NearKind::Signature => "signature".to_owned(),
                NearKind::Undetermined => "undetermined".to_owned(),
            };
            format!("{}: {kind}", shown(snapshot, n.iface))
        })
        .collect();
    out.sort();
    out
}

/// A package `app` with `files` under `src/`, `main.cheby` open.
struct Pkg {
    _temp: Temp,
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
        Self {
            _temp: temp,
            analyzed,
        }
    }

    fn snapshot(&self) -> &Snapshot {
        &self.analyzed.snapshot
    }

    /// The satisfaction of `ty` read from the module at `from`.
    fn of(&self, from: &str, ty: DefId) -> Arc<Satisfaction> {
        satisfaction(&self.analyzed, view(self.snapshot(), from), ty)
    }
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

/// A local type with `show` and `compare` satisfies the builtin `Show` and
/// std's `ops::Compare`, with no condition.
#[test]
fn local_type_lists_satisfied() {
    let pkg = Pkg::new("sat_local", &[("main.cheby", POINT)]);
    let snapshot = pkg.snapshot();
    let point = ty(snapshot, "app", "Point");
    let found = pkg.of("app", point);
    assert_eq!(
        satisfied(snapshot, point, &found),
        ["Show", "std::ops::Compare"]
    );
    assert_eq!(near(snapshot, &found), Vec::<String>::new());
}

/// `Box<T>` with `show<T: Show>` satisfies `Show` when `T: Show` (D-064):
/// the bound the type's parameter lacks is a condition, not a miss.
#[test]
fn conditional_gets_when() {
    let main = "//! Boxes.

/// A box.
pub type Box<T> {
  value: T,
}

pub fn show<T: Show>(b: Box<T>) -> String {
  \"{b.value}\"
}

fn main() {
  assert show(Box { value: 1 }) == \"1\"
}
";
    let pkg = Pkg::new("sat_when", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let boxed = ty(snapshot, "app", "Box");
    let found = pkg.of("app", boxed);
    assert_eq!(satisfied(snapshot, boxed, &found), ["Show when T: Show"]);
    assert_eq!(near(snapshot, &found), Vec::<String>::new());
}

/// An empty interface is satisfied by every type, so it is never listed
/// (D-166). `compute` goes through `interfaces_of`, which skips it; this
/// guards against a scan that bypasses it (R-20).
#[test]
fn empty_interface_never_listed() {
    let main = "//! Markers.

/// Nothing to provide.
pub interface Marker {}

/// A tag.
pub type Tag {
  name: String,
}

fn main() {
  let t = Tag { name: \"a\" }
  assert t.name == \"a\"
}
";
    let pkg = Pkg::new("sat_empty", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let tag = ty(snapshot, "app", "Tag");
    let found = pkg.of("app", tag);
    let marker = item(snapshot, "app", Namespace::Type, "Marker");
    assert!(found.satisfied.iter().all(|s| s.iface != marker));
    assert!(found.near.iter().all(|n| n.iface != marker));
}

/// A `pub` type whose `show` is package-visible misses `Show` for
/// visibility (D-164), a near miss G2-Q2 (D-2150) keeps.
#[test]
fn less_visible_is_near_miss() {
    let main = "//! Points.

/// A point.
pub type P {
  x: Int,
}

fn show(p: P) -> String {
  \"{p.x}\"
}

fn main() {
  assert show(P { x: 1 }) == \"1\"
}
";
    let pkg = Pkg::new("sat_less_visible", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let p = ty(snapshot, "app", "P");
    let found = pkg.of("app", p);
    assert_eq!(satisfied(snapshot, p, &found), Vec::<String>::new());
    assert_eq!(near(snapshot, &found), ["Show: less visible"]);
}

/// Two types in one module, `show` for the second: the first gets no
/// `Signature` near miss, since that `show` is the other type's (D-045),
/// though the solver's reason for it is a signature.
#[test]
fn signature_hidden_for_other_type() {
    let main = "//! Two types.

/// A first type.
pub type First {
  a: Int,
}

/// A second type.
pub type Second {
  b: Int,
}

pub fn show(s: Second) -> String {
  \"{s.b}\"
}

fn main() {
  let f = First { a: 1 }
  assert show(Second { b: f.a }) == \"1\"
}
";
    let pkg = Pkg::new("sat_other_type", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let first = ty(snapshot, "app", "First");
    let second = ty(snapshot, "app", "Second");
    // The solver's reason is a signature, which the filter drops.
    let app = view(snapshot, "app");
    let input = snapshot.query_input(app.id(), app).expect("an input");
    let types = &snapshot.globals().types;
    let generics = generics_of(snapshot, first);
    let verdict = satisfies(
        &input.input,
        input.own,
        &generics,
        types.named(first, []),
        builtin::SHOW,
    )
    .expect("a verdict");
    assert!(
        matches!(&verdict, Verdict::No(err) if matches!(err.reason, Reason::Signature { .. })),
        "{verdict:?}"
    );
    let found = pkg.of("app", first);
    assert_eq!(near(snapshot, &found), Vec::<String>::new());
    assert_eq!(
        satisfied(snapshot, second, &pkg.of("app", second)),
        ["Show"]
    );
}

/// A `show` whose type parameter its `Self` parameter does not determine
/// does not count (D-504), a near miss G2-Q2 (D-2150) keeps.
#[test]
fn undetermined_is_near_miss() {
    let main = "//! Boxes.

/// A box.
pub type Box {
  value: Int,
}

pub fn show<U>(b: Box) -> String {
  \"{b.value}\"
}

fn main() {
  let b = Box { value: 1 }
  assert b.value == 1
}
";
    let pkg = Pkg::new("sat_undetermined", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let boxed = ty(snapshot, "app", "Box");
    let found = pkg.of("app", boxed);
    assert_eq!(near(snapshot, &found), ["Show: undetermined"]);
}

const THREE: &str = "//! Interfaces to miss.

/// Three functions.
pub interface Three {
  fn first(value: Self) -> Int
  fn second(value: Self) -> Int
  fn third(value: Self) -> Int
}

/// One function.
pub interface One {
  fn only(value: Self) -> Int
}
";

/// A near miss is a `Missing` verdict with exactly one function missing
/// and another there (G2-Q2, D-2150): `Three` with one of its three present
/// is no near miss, though the solver names only one missing function
/// (P-14); with two present it is; `One` with none present never is.
#[test]
fn missing_rule() {
    let one_present = "//! One of three.

/// Has `first`.
pub type A {
  n: Int,
}

pub fn first(a: A) -> Int {
  a.n
}
";
    let two_present = "//! Two of three.

/// Has `first` and `second`.
pub type B {
  n: Int,
}

pub fn first(b: B) -> Int {
  b.n
}

pub fn second(b: B) -> Int {
  b.n
}
";
    let main = "//! Root.

import app::one
import app::two

fn main() {
  assert one::first(one::A { n: 1 }) == two::second(two::B { n: 1 })
}
";
    let pkg = Pkg::new(
        "sat_missing",
        &[
            ("main.cheby", main),
            ("ifaces.cheby", THREE),
            ("one.cheby", one_present),
            ("two.cheby", two_present),
        ],
    );
    let snapshot = pkg.snapshot();
    let a = ty(snapshot, "app::one", "A");
    let b = ty(snapshot, "app::two", "B");
    assert_eq!(near(snapshot, &pkg.of("app", a)), Vec::<String>::new());
    assert_eq!(
        near(snapshot, &pkg.of("app", b)),
        ["app::ifaces::Three: missing third"]
    );
}

/// Std's key and call-site functions never count (D-1593, D-1630), and a
/// verdict for that reason is no near miss (G2-Q2, D-2150; R-22), even in
/// a std checkout, where std's types are the session's own.
#[test]
fn key_and_call_site_never_near() {
    let probe = "//! Interfaces that a key and a log function would provide.

/// What `context::key` would provide.
pub interface Keyed {
  fn key(value: Self) -> Int
  fn width(value: Self) -> Int
}

/// What `log::info` would provide.
pub interface Loud {
  fn info(value: Self) -> Nil
  fn pitch(value: Self) -> Int
}
";
    let checkout = Checkout::new("sat_key");
    let analyzed = checkout.analyze(&[("std/probe_keyed.cheby", probe)]);
    let snapshot = &*analyzed.snapshot;
    let key = ty(snapshot, "std::context", "Key");
    let level = ty(snapshot, "std::log", "Level");
    let keyed = item(snapshot, "std::probe_keyed", Namespace::Type, "Keyed");
    let loud = item(snapshot, "std::probe_keyed", Namespace::Type, "Loud");
    assert!(view(snapshot, "std::context").is_own());
    let reader = view(snapshot, "std::probe_keyed");
    for (ty, iface, key_reason) in [(key, keyed, true), (level, loud, false)] {
        // The solver's reason is the key or call-site rule.
        let found = compute(snapshot, reader, ty.module, ty).expect("an answer");
        let input = snapshot.query_input(reader.id(), reader).expect("an input");
        let generics = generics_of(snapshot, ty);
        let args: Vec<_> = generics
            .params
            .iter_enumerated()
            .map(|(param, _)| snapshot.globals().types.param(param))
            .collect();
        let self_ty = snapshot.globals().types.named(ty, args);
        let verdict = satisfies(&input.input, input.own, &generics, self_ty, iface).unwrap();
        let Verdict::No(err) = &verdict else {
            panic!("{verdict:?}");
        };
        if key_reason {
            assert!(matches!(err.reason, Reason::KeyFunction { .. }), "{err:?}");
        } else {
            assert!(
                matches!(err.reason, Reason::CallSiteFunction { .. }),
                "{err:?}"
            );
        }
        assert!(
            found.near.iter().all(|n| n.iface != iface),
            "{:?}",
            found.near
        );
    }
}

/// A `Missing` near miss counts only the functions that can count for the
/// type (D-2169): `show` is `Second`'s (D-045), so `First` nearly
/// satisfies neither interface, whichever of `show` and `width` each
/// declares first, while `Second`, which has its `show` and lacks
/// `width`, nearly satisfies both.
#[test]
fn missing_counts_only_functions_for_the_type() {
    let main = "//! Two types in one module; `show` is the second type's (D-045).

/// `show` first.
interface ShowFirst {
  fn show(value: Self) -> String
  fn width(value: Self) -> Int
}

/// `width` first.
interface WidthFirst {
  fn width(value: Self) -> Int
  fn show(value: Self) -> String
}

type First {
  a: Int,
}

type Second {
  b: Int,
}

fn show(s: Second) -> String {
  \"{s.b}\"
}

fn main() {
  let f = First { a: 1 }
  assert show(Second { b: f.a }) == \"1\"
}
";
    let pkg = Pkg::new("sat_order", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let first = ty(snapshot, "app", "First");
    let second = ty(snapshot, "app", "Second");
    assert_eq!(near(snapshot, &pkg.of("app", first)), Vec::<String>::new());
    assert_eq!(
        near(snapshot, &pkg.of("app", second)),
        [
            "app::ShowFirst: missing width",
            "app::WidthFirst: missing width"
        ]
    );
}

/// "For another type" (D-045) is read at the positions where the
/// interface function has `Self` (D-2169), in the `Missing` rule,
/// whichever function each interface declares first.
/// `contains(r: Rect, p: Point)` is `Rect`'s: it names `Point` only where
/// `contains(Self, Point)` has `Point`. So `Rect`, which lacks only
/// `area`, nearly satisfies both interfaces, and `Point` neither: for
/// `Region` the solver's reason is a signature, for `AreaFirst` the
/// missing `area`. [`signature_filter_only_at_self`] pins the same reading
/// in the `Signature` filter.
#[test]
fn for_other_type_only_at_self() {
    let main = "//! A function that takes the type and another type of the module.

/// `contains` first.
interface Region {
  fn contains(region: Self, point: Point) -> Bool
  fn area(region: Self) -> Int
}

/// `area` first.
interface AreaFirst {
  fn area(region: Self) -> Int
  fn contains(region: Self, point: Point) -> Bool
}

type Point {
  x: Int,
}

type Rect {
  w: Int,
}

fn contains(r: Rect, p: Point) -> Bool {
  p.x < r.w
}

fn main() {
  assert contains(Rect { w: 2 }, Point { x: 1 })
}
";
    let pkg = Pkg::new("sat_self_position", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let point = ty(snapshot, "app", "Point");
    let rect = ty(snapshot, "app", "Rect");
    let region = item(snapshot, "app", Namespace::Type, "Region");
    let app = view(snapshot, "app");
    let input = snapshot.query_input(app.id(), app).expect("an input");
    let types = &snapshot.globals().types;
    let generics = generics_of(snapshot, point);
    let verdict = satisfies(
        &input.input,
        input.own,
        &generics,
        types.named(point, []),
        region,
    )
    .expect("a verdict");
    assert!(
        matches!(&verdict, Verdict::No(err) if matches!(err.reason, Reason::Signature { .. })),
        "{verdict:?}"
    );
    assert_eq!(near(snapshot, &pkg.of("app", point)), Vec::<String>::new());
    assert_eq!(
        near(snapshot, &pkg.of("app", rect)),
        ["app::AreaFirst: missing area", "app::Region: missing area"]
    );
}

/// The `Signature` filter reads "for another type" at the `Self`
/// positions too (D-2169). `contains(r: Rect, p: Point) -> Int` has `Rect`
/// at `Self` and the wrong return type, so `Rect` nearly satisfies
/// `Region` by its signature and `AreaFirst` by the missing `area`, and
/// `Point` neither. Reading another type in any parameter there, as the
/// `Missing` rule did before, would drop `Region`'s line, and the answer
/// would depend on the order of the interface's functions again.
#[test]
fn signature_filter_only_at_self() {
    let main = "//! The type at `Self`, a wrong return type, another type elsewhere.

/// `contains` first.
interface Region {
  fn contains(region: Self, point: Point) -> Bool
  fn area(region: Self) -> Int
}

/// `area` first.
interface AreaFirst {
  fn area(region: Self) -> Int
  fn contains(region: Self, point: Point) -> Bool
}

type Point {
  x: Int,
}

type Rect {
  w: Int,
}

fn contains(r: Rect, p: Point) -> Int {
  p.x + r.w
}

fn main() {
  assert contains(Rect { w: 2 }, Point { x: 1 }) == 3
}
";
    let pkg = Pkg::new("sat_signature_self", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let point = ty(snapshot, "app", "Point");
    let rect = ty(snapshot, "app", "Rect");
    assert_eq!(near(snapshot, &pkg.of("app", point)), Vec::<String>::new());
    assert_eq!(
        near(snapshot, &pkg.of("app", rect)),
        ["app::AreaFirst: missing area", "app::Region: signature"]
    );
}

/// The `Self` positions are found inside generic arguments, tuples and
/// function types too (D-2169): `total(xs: List<Second>)`,
/// `pair(p: (Second, Int))` and `each(f: fn(Second) -> Int)` are
/// `Second`'s, so `First` nearly satisfies neither interface in either
/// order, while `Second`, which lacks only `width`, nearly satisfies both.
#[test]
fn for_other_type_inside_nested_types() {
    let cases = [
        (
            "List<Self>",
            "total",
            "List<Second>",
            "{\n  case xs {\n    [] => 0\n    [x, ..] => x.b\n  }\n}",
        ),
        (
            "(Self, Int)",
            "pair",
            "(Second, Int)",
            "{\n  let (s, n) = xs\n  s.b + n\n}",
        ),
        (
            "fn(Self) -> Int",
            "each",
            "fn(Second) -> Int",
            "{\n  xs(Second { b: 1 })\n}",
        ),
    ];
    for (required, func, found, body) in cases {
        let main = format!(
            "//! `Self` inside another type: `{func}` is the second type's.

/// `{func}` first.
interface FnFirst {{
  fn {func}({required}) -> Int
  fn width(value: Self) -> Int
}}

/// `width` first.
interface WidthFirst {{
  fn width(value: Self) -> Int
  fn {func}({required}) -> Int
}}

type First {{
  a: Int,
}}

type Second {{
  b: Int,
}}

fn {func}(xs: {found}) -> Int {body}

fn main() {{
  let f = First {{ a: 1 }}
  assert f.a == 1
}}
"
        );
        let pkg = Pkg::new(&format!("sat_nested_{func}"), &[("main.cheby", &main)]);
        let snapshot = pkg.snapshot();
        let first = ty(snapshot, "app", "First");
        let second = ty(snapshot, "app", "Second");
        assert_eq!(
            near(snapshot, &pkg.of("app", first)),
            Vec::<String>::new(),
            "{func}"
        );
        assert_eq!(
            near(snapshot, &pkg.of("app", second)),
            [
                "app::FnFirst: missing width",
                "app::WidthFirst: missing width"
            ],
            "{func}"
        );
    }
}

/// A key or call-site function there by name keeps a `Missing` near miss
/// away too (D-2169), when the interface declares the missing function
/// first, so that the solver's reason is `Missing`, not the key or
/// call-site rule (D-1593, D-1630). In a std checkout, where
/// `context::Key` and `log::Level` are the session's own.
#[test]
fn key_or_call_site_by_name_is_no_near_miss() {
    let probe = "//! Interfaces whose first function is missing.

/// `width`, then what `context::key` would provide.
pub interface WidthKeyed {
  fn width(value: Self) -> Int
  fn key(value: Self) -> Int
}

/// `pitch`, then what `log::info` would provide.
pub interface PitchLoud {
  fn pitch(value: Self) -> Int
  fn info(value: Self) -> Nil
}
";
    let checkout = Checkout::new("sat_key_order");
    let analyzed = checkout.analyze(&[("std/probe_order.cheby", probe)]);
    let snapshot = &*analyzed.snapshot;
    let key = ty(snapshot, "std::context", "Key");
    let level = ty(snapshot, "std::log", "Level");
    let keyed = item(snapshot, "std::probe_order", Namespace::Type, "WidthKeyed");
    let loud = item(snapshot, "std::probe_order", Namespace::Type, "PitchLoud");
    assert!(view(snapshot, "std::context").is_own());
    let reader = view(snapshot, "std::probe_order");
    for (ty, iface) in [(key, keyed), (level, loud)] {
        let input = snapshot.query_input(reader.id(), reader).expect("an input");
        let generics = generics_of(snapshot, ty);
        let args: Vec<_> = generics
            .params
            .iter_enumerated()
            .map(|(param, _)| snapshot.globals().types.param(param))
            .collect();
        let self_ty = snapshot.globals().types.named(ty, args);
        // The solver's reason is the missing first function.
        let verdict = satisfies(&input.input, input.own, &generics, self_ty, iface).unwrap();
        let Verdict::No(err) = &verdict else {
            panic!("{verdict:?}");
        };
        assert!(matches!(err.reason, Reason::Missing { .. }), "{err:?}");
        let found = compute(snapshot, reader, ty.module, ty).expect("an answer");
        assert!(
            found.near.iter().all(|n| n.iface != iface),
            "{:?}",
            found.near
        );
    }
}

/// A builtin type is never own (D-2170): in a std checkout, where its home
/// `std::int` is the session's own, `Int`, which has `show` and lacks
/// `width`, nearly satisfies no `Pretty`, while a std type of the
/// checkout with the same functions does.
#[test]
fn builtin_type_never_own() {
    let probe = "//! What prints and measures.

/// What prints and measures.
pub interface Pretty {
  fn show(value: Self) -> String
  fn width(value: Self) -> Int
}

/// A gauge that shows and does not measure.
pub type Gauge {
  n: Int,
}

pub fn show(g: Gauge) -> String {
  \"{g.n}\"
}
";
    let checkout = Checkout::new("sat_builtin_own");
    let analyzed = checkout.analyze(&[("std/probe_pretty.cheby", probe)]);
    let snapshot = &*analyzed.snapshot;
    assert!(view(snapshot, "std::int").is_own());
    let reader = view(snapshot, "std::probe_pretty");
    let int = satisfaction(&analyzed, reader, builtin::INT);
    assert!(
        int.satisfied
            .iter()
            .any(|s| shown(snapshot, s.iface) == "Show"),
        "{:?}",
        int.satisfied
    );
    assert_eq!(near(snapshot, &int), Vec::<String>::new());
    let gauge = ty(snapshot, "std::probe_pretty", "Gauge");
    assert_eq!(
        near(snapshot, &satisfaction(&analyzed, reader, gauge)),
        ["std::probe_pretty::Pretty: missing width"]
    );
}

/// From a package module: std's and builtin types, each from its home
/// (R-18): `List` and `Option` satisfy `Show` when their element does,
/// `Int` (home `std::int`) `Show` and `ops::Compare`, `json::Value` and
/// `Bytes` not `Show` (D-362, D-388), `Secret<T>` `Show` for every `T`
/// (D-1903). A package's `Pretty` of `show` and `width` is no near miss
/// of `Int`, which is no type of the session's own (G2-Q3, D-2151; R-11).
/// `Map` satisfies the package's `Sized` through `map::size`.
#[test]
fn std_and_builtin_types() {
    let main = "//! Std's types.

import std::bytes
import std::json
import std::map
import std::secret

/// What prints and measures.
pub interface Pretty {
  fn show(value: Self) -> String
  fn width(value: Self) -> Int
}

/// What has a size, as `map::size` gives one.
pub interface Sized {
  fn size(value: Self) -> Int
}

fn main() {
  let m = map::from_list([(1, 2)])
  let s = secret::new(1)
  let b = bytes::from_string(\"a\")
  assert map::size(m) == 1
  assert json::to_string(json::null()) == \"null\"
  assert secret::expose(s) == bytes::length(b)
}
";
    let pkg = Pkg::new("sat_std", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let all = |ty| satisfied(snapshot, ty, &pkg.of("app", ty));
    let has = |ty, iface: &str| all(ty).iter().any(|s| s == iface);
    assert!(
        has(builtin::LIST, "Show when T: Show"),
        "{:?}",
        all(builtin::LIST)
    );
    assert!(
        has(builtin::OPTION, "Show when T: Show"),
        "{:?}",
        all(builtin::OPTION)
    );
    assert!(has(builtin::INT, "Show"), "{:?}", all(builtin::INT));
    assert!(
        has(builtin::INT, "std::ops::Compare"),
        "{:?}",
        all(builtin::INT)
    );
    let value = ty(snapshot, "std::json", "Value");
    assert!(
        !all(value).iter().any(|s| s.starts_with("Show")),
        "{:?}",
        all(value)
    );
    assert!(!all(builtin::BYTES).iter().any(|s| s.starts_with("Show")));
    let secret = ty(snapshot, "std::secret", "Secret");
    assert!(has(secret, "Show"), "{:?}", all(secret));
    // `Map`'s functions are its home's, `std::map`, whose `size` makes it
    // satisfy the package's `Sized`.
    assert_eq!(all(builtin::MAP), ["app::Sized"]);
    // `Int` has `show` and lacks `width`, but is not the package's.
    let int = pkg.of("app", builtin::INT);
    assert_eq!(near(snapshot, &int), Vec::<String>::new());
}

/// `Never` is declared in no module, so it satisfies nothing but empty
/// interfaces, which are not listed, and misses nothing (D-492).
#[test]
fn never_has_nothing() {
    let pkg = Pkg::new("sat_never", &[("main.cheby", POINT)]);
    let found = pkg.of("app", builtin::NEVER);
    assert!(found.satisfied.is_empty(), "{:?}", found.satisfied);
    assert!(found.near.is_empty(), "{:?}", found.near);
}

/// The root module of the path dependency `geo`: an interface of two
/// functions and a type that satisfies `ops::Compare`; a package-visible
/// interface, which `app`'s `Square` would satisfy, and a package-visible
/// type that satisfies `Shape`, neither of which `app` can name.
const GEOMETRY: &str = "//! Shapes.

/// What has an area and a name.
pub interface Shape {
  fn area(shape: Self) -> Float
  fn name(shape: Self) -> String
}

/// What has a name, seen only in this package.
interface Named {
  fn name(value: Self) -> String
}

/// A length.
pub type Meters {
  value: Int,
}

pub fn compare(a: Meters, b: Meters) -> Order {
  Equal
}

/// A length seen only in this package.
type Inches {
  value: Float,
}

fn area(i: Inches) -> Float {
  i.value
}

fn name(i: Inches) -> String {
  \"inches\"
}
";

/// The package `app` with `files` under `src/`, `main.cheby` open, and the
/// path dependency `geo` of [`GEOMETRY`].
fn with_dependency(name: &str, files: &[(&str, &str)]) -> Pkg {
    // `Temp::package` writes files directly under `src/`; a nested one,
    // such as `a/x.cheby`, is written here.
    let (nested, flat): (Vec<_>, Vec<_>) = files.iter().partition(|(file, _)| file.contains('/'));
    let temp = Temp::package(name, &flat);
    for (file, text) in nested {
        let path = temp.src(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let main = files
        .iter()
        .find(|(file, _)| *file == "main.cheby")
        .map(|(_, text)| *text)
        .expect("a main");
    let files = [
        (
            "cheby.toml",
            "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeo = { path = \"geometry\" }\n",
        ),
        (
            "geometry/cheby.toml",
            "name = \"geometry\"\nversion = \"0.1.0\"\nkind = \"library\"\n",
        ),
        ("geometry/src/main.cheby", GEOMETRY),
    ];
    for (path, text) in files {
        let path = temp.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let analyzed = analyze(&temp.0, &[(temp.src("main.cheby"), main)]);
    Pkg {
        _temp: temp,
        analyzed,
    }
}

/// A type that satisfies a path dependency's `pub` interface lists it
/// (D-1386, D-1874). The dependency's package-visible interface `Named`,
/// which `Square` would satisfy, is no candidate and cannot be named from
/// `app`; its package-visible `Inches`, which satisfies `Shape`, is no
/// satisfier `app` lists (G2-Q4, D-2152).
#[test]
fn dependency_interface() {
    let main = "//! Root.

import geo

/// A square.
pub type Square {
  side: Float,
}

pub fn area(s: Square) -> Float {
  s.side * s.side
}

pub fn name(s: Square) -> String {
  \"square\"
}

fn main() {
  let s = Square { side: 1.0 }
  assert area(s) == 1.0
}
";
    let pkg = with_dependency("sat_dep", &[("main.cheby", main)]);
    let snapshot = pkg.snapshot();
    let square = ty(snapshot, "app", "Square");
    let found = pkg.of("app", square);
    assert!(
        satisfied(snapshot, square, &found)
            .iter()
            .any(|s| s == "geometry#0.1::Shape"),
        "{:?}",
        satisfied(snapshot, square, &found)
    );
    assert!(
        !satisfied(snapshot, square, &found)
            .iter()
            .any(|s| s == "geometry#0.1::Named"),
        "{:?}",
        satisfied(snapshot, square, &found)
    );
    let app = view(snapshot, "app");
    let named = item(snapshot, "geometry#0.1", Namespace::Type, "Named");
    let shape = item(snapshot, "geometry#0.1", Namespace::Type, "Shape");
    assert!(!nameable(snapshot, app, named));
    assert!(nameable(snapshot, app, shape));
    let listed: Vec<String> = satisfiers(&pkg.analyzed, app, shape, &CancelToken::new())
        .expect("no cancel")
        .iter()
        .map(|s| shown(snapshot, s.ty))
        .collect();
    assert_eq!(listed, ["app::Square"]);
}

/// A type of `a` satisfies `a`'s `priv` interface; `b` cannot name it
/// (G2-Q4, D-2152; R-12), while `a` can. `a`'s package-visible interface
/// is nameable from every module of the package.
#[test]
fn private_interface_not_nameable() {
    let a = "//! A module with a private and a package-visible interface.

/// Measured.
priv interface Sized {
  fn size(value: Self) -> Int
}

/// Long, seen in the whole package.
interface Lengthy {
  fn length(value: Self) -> Int
}

/// A rope.
pub type Rope {
  length: Int,
}

pub fn size(r: Rope) -> Int {
  r.length
}
";
    let main = "//! Root.

import app::a

fn main() {
  assert a::size(a::Rope { length: 1 }) == 1
}
";
    let pkg = Pkg::new("sat_private", &[("main.cheby", main), ("a.cheby", a)]);
    let snapshot = pkg.snapshot();
    let rope = ty(snapshot, "app::a", "Rope");
    let sized = item(snapshot, "app::a", Namespace::Type, "Sized");
    let found = pkg.of("app", rope);
    assert!(found.satisfied.iter().any(|s| s.iface == sized));
    assert!(!nameable(snapshot, view(snapshot, "app"), sized));
    assert!(nameable(snapshot, view(snapshot, "app::a"), sized));
    assert!(nameable(snapshot, view(snapshot, "app"), builtin::SHOW));
    let lengthy = item(snapshot, "app::a", Namespace::Type, "Lengthy");
    assert!(nameable(snapshot, view(snapshot, "app"), lengthy));
    assert!(nameable(snapshot, view(snapshot, "app::a"), lengthy));
}

/// The memo answers the same `Arc` twice, also from another module: its
/// key has no `from` (G2-Q4, D-2152).
#[test]
fn memo_returns_same_arc() {
    let other = "//! Another module of the package.

import app

/// The point at the origin.
pub fn origin() -> app::Point {
  app::Point { x: 0, y: 0 }
}
";
    let pkg = Pkg::new("sat_memo", &[("main.cheby", POINT), ("other.cheby", other)]);
    let point = ty(pkg.snapshot(), "app", "Point");
    let first = pkg.of("app::other", point);
    assert_eq!(
        satisfied(pkg.snapshot(), point, &first),
        ["Show", "std::ops::Compare"]
    );
    let again = pkg.of("app::other", point);
    let second = pkg.of("app", point);
    assert!(Arc::ptr_eq(&first, &again));
    assert!(Arc::ptr_eq(&first, &second));
}

/// `fn show(p: Point)` provides `Show`'s `show` for `Point`, and
/// `list::show` provides it for the builtin `List` homed at `std::list`
/// (G2-Q5, D-2153).
#[test]
fn provided_by_function() {
    let pkg = Pkg::new("sat_provided", &[("main.cheby", POINT)]);
    let snapshot = pkg.snapshot();
    let app = view(snapshot, "app");
    let show = item(snapshot, "app", Namespace::Value, "show");
    let point = ty(snapshot, "app", "Point");
    let found = provided_by(&pkg.analyzed, app, show);
    let shown_all = |found: &[super::Provided]| -> Vec<String> {
        found
            .iter()
            .map(|p| {
                format!(
                    "{} {} {}",
                    shown(snapshot, p.ty),
                    shown(snapshot, p.iface),
                    shown(snapshot, p.provided)
                )
            })
            .collect()
    };
    assert_eq!(shown_all(&found), ["app::Point Show show"]);
    assert_eq!(found[0].ty, point);
    assert_eq!(found[0].provided, builtin::SHOW_FN);
    let list_show = item(snapshot, "std::list", Namespace::Value, "show");
    let found = provided_by(&pkg.analyzed, app, list_show);
    assert_eq!(shown_all(&found), ["List Show show"]);
    assert_eq!(found[0].when.len(), 1);
    // Not a function: nothing.
    assert!(provided_by(&pkg.analyzed, app, point).is_empty());
}

/// The module `app::a1` of `satisfiers_order`.
const ORDER_A1: &str = "//! Module a1: after `app::a::x` by segment, before it by text.

/// In the module `a1`.
pub type Gamma {
  n: Int,
}

pub fn compare(a: Gamma, b: Gamma) -> Order {
  Equal
}
";

/// The module `app::a::x` of `satisfiers_order`.
const ORDER_A_X: &str = "//! Module a::x: before `app::a1` by segment, after it by text.

/// In the module `a::x`.
pub type Delta {
  n: Int,
}

pub fn compare(a: Delta, b: Delta) -> Order {
  Equal
}
";

/// The satisfiers of an interface come in G2-Q4's (D-2152) groups, own
/// modules, dependencies, std, builtin, each by module path, then name.
/// Paths compare segment by segment, so `app::a::x` comes before
/// `app::a1`, which their text would put the other way round. A type the
/// cursor's module cannot name, such as std's private `Job` of
/// `std::heap`, which has a `compare` of its own, is absent.
#[test]
fn satisfiers_order() {
    let a = "//! Module a.

/// In the first module.
pub type Beta {
  n: Int,
}

pub fn compare(a: Beta, b: Beta) -> Order {
  Equal
}
";
    let b = "//! Module b: two types that count.

/// Last by name.
pub type Zed {
  n: Int,
}

/// First by name.
pub type Alpha {
  n: Int,
}

/// Counts anything.
pub fn count<T>(x: T) -> Int {
  1
}

pub fn compare(a: Alpha, b: Alpha) -> Order {
  Equal
}
";
    let main = "//! Root.

import std::heap
import std::log

import geo

import app::a
import app::a1
import app::a::x
import app::b

/// What counts.
pub interface Counted {
  fn count(value: Self) -> Int
}

fn main() {
  let h = heap::from_list([1])
  let g = a1::Gamma { n: 1 }
  let d = x::Delta { n: 1 }
  assert log::compare(log::Info, log::Warn) == Less
  assert heap::size(h) == b::count(a::Beta { n: 1 })
  assert a1::compare(g, g) == x::compare(d, d)
}
";
    let pkg = with_dependency(
        "sat_order",
        &[
            ("main.cheby", main),
            ("a.cheby", a),
            ("a1.cheby", ORDER_A1),
            ("a/x.cheby", ORDER_A_X),
            ("b.cheby", b),
        ],
    );
    let snapshot = pkg.snapshot();
    let app = view(snapshot, "app");
    let cancel = CancelToken::new();
    let listed = |iface| -> Vec<String> {
        satisfiers(&pkg.analyzed, app, iface, &cancel)
            .expect("no cancel")
            .iter()
            .map(|s| shown(snapshot, s.ty))
            .collect()
    };
    let compare = item(snapshot, "std::ops", Namespace::Type, "Compare");
    let found = listed(compare);
    let at = |name: &str| {
        found
            .iter()
            .position(|s| s == name)
            .unwrap_or_else(|| panic!("{name} in {found:?}"))
    };
    // Own modules by path, then the dependency, then std, then builtin.
    assert_eq!(
        &found[..4],
        [
            "app::a::Beta",
            "app::a::x::Delta",
            "app::a1::Gamma",
            "app::b::Alpha"
        ]
    );
    assert_eq!(found[4], "geometry#0.1::Meters");
    assert!(at("std::log::Level") < at("Int"));
    let std: Vec<&String> = found.iter().filter(|s| s.starts_with("std::")).collect();
    let mut sorted = std.clone();
    sorted.sort();
    assert_eq!(std, sorted);
    assert!(found.iter().rev().take_while(|s| !s.contains("::")).count() > 1);
    assert!(!found.iter().any(|s| s == "std::heap::Job"), "{found:?}");
    // Within a module, by name.
    let counted = item(snapshot, "app", Namespace::Type, "Counted");
    assert_eq!(listed(counted)[..2], ["app::b::Alpha", "app::b::Zed"]);
    // A cancelled request stops.
    cancel.cancel();
    assert!(satisfiers(&pkg.analyzed, app, compare, &cancel).is_err());
}

/// A near miss's reason, read from a third module, names types as that
/// module writes them, not as the type's module does (R-18).
#[test]
fn reason_line_spelling() {
    let solid = "//! Solids.

/// What has an area and a volume.
pub interface Solid {
  fn area(solid: Self) -> Float
  fn volume(solid: Self) -> Float
}
";
    let shapes = "//! Shapes.

/// A cube.
pub type Cube {
  side: Float,
}

pub fn area(c: Cube) -> Float {
  c.side * c.side
}
";
    let main = "//! Root.

import app::shapes

fn main() {
  assert shapes::area(shapes::Cube { side: 1.0 }) == 1.0
}
";
    let pkg = Pkg::new(
        "sat_reason",
        &[
            ("main.cheby", main),
            ("shapes.cheby", shapes),
            ("solid.cheby", solid),
        ],
    );
    let snapshot = pkg.snapshot();
    let cube = ty(snapshot, "app::shapes", "Cube");
    let found = pkg.of("app", cube);
    assert_eq!(
        near(snapshot, &found),
        ["app::solid::Solid: missing volume"]
    );
    let near = &found.near[0];
    let line = |from: &str| reason_line(snapshot, view(snapshot, from), cube, near);
    assert_eq!(
        line("app").as_deref(),
        Some("`app::shapes` has no function `volume(shapes::Cube) -> Float`")
    );
    assert_eq!(
        line("app::shapes").as_deref(),
        Some("`app::shapes` has no function `volume(Cube) -> Float`")
    );
}

/// The same for `Int` in a std checkout, read from a third module: the
/// reason names `Int`'s home, never the builtin module, which has no text
/// to lend (R-18). A builtin type is never own, so `Int` has no near miss
/// there (D-2170), and the near miss is built from the solver's verdict.
#[test]
fn reason_line_on_int() {
    let pretty = "//! What prints and measures.

/// What prints and measures.
pub interface Pretty {
  fn show(value: Self) -> String
  fn width(value: Self) -> Int
}
";
    let reader = "//! Reads `Int`.

import std::int

/// The text of `n`.
pub fn text(n: Int) -> String {
  int::show(n)
}
";
    let checkout = Checkout::new("sat_reason_int");
    let analyzed = checkout.analyze(&[
        ("std/probe_pretty.cheby", pretty),
        ("std/probe_reader.cheby", reader),
    ]);
    let snapshot = &*analyzed.snapshot;
    let reader = view(snapshot, "std::probe_reader");
    let pretty = item(snapshot, "std::probe_pretty", Namespace::Type, "Pretty");
    let found = satisfaction(&analyzed, reader, builtin::INT);
    assert!(
        found.near.iter().all(|n| n.iface != pretty),
        "{:?}",
        found.near
    );
    let input = snapshot.query_input(reader.id(), reader).expect("an input");
    let generics = generics_of(snapshot, builtin::INT);
    let self_ty = snapshot.globals().types.named(builtin::INT, []);
    let verdict = satisfies(&input.input, input.own, &generics, self_ty, pretty).unwrap();
    let Verdict::No(err) = verdict else {
        panic!("{verdict:?}");
    };
    let interfaces = snapshot.interfaces();
    let read = |def: DefId| interfaces.get(def.module).and_then(|i| i.item(def.index));
    let width = interface_fns(pretty, &read).unwrap()[1];
    let near = Near {
        iface: pretty,
        kind: NearKind::Missing { missing: width },
        err,
    };
    assert_eq!(
        reason_line(snapshot, reader, builtin::INT, &near).as_deref(),
        Some("`std::int` has no function `width(Int) -> Int`")
    );
}

/// `satisfaction` from a view of another snapshot answers empty and is not
/// memoized: a later call from a good view answers the type's interfaces
/// (P-8).
#[test]
fn failed_input_is_not_memoized() {
    let pkg = Pkg::new("sat_failed", &[("main.cheby", POINT)]);
    let other = Pkg::new("sat_failed_other", &[("main.cheby", POINT)]);
    let point = ty(pkg.snapshot(), "app", "Point");
    let stranger = view(other.snapshot(), "app");
    assert!(compute(pkg.snapshot(), stranger, point.module, point).is_none());
    let empty = satisfaction(&pkg.analyzed, stranger, point);
    assert!(empty.satisfied.is_empty());
    let found = pkg.of("app", point);
    assert_eq!(
        satisfied(pkg.snapshot(), point, &found),
        ["Show", "std::ops::Compare"]
    );
}
