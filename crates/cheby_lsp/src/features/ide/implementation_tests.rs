//! Tests of `implementation` (plan §3.3, W12 B): each row of X §2.5 with
//! G2-Q4's (D-2152) order and filter. Each runs only the front end, so it
//! runs on Windows too (D-1516).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cheby_driver::analysis::{
    DefId, FileLocation, Globals, ModuleView, Namespace, Snapshot, StdBase, TextRange,
};
use serde_json::{Value, json};

use super::implementation;
use crate::features::handlers::implementation::implementation as handler;
use crate::features::handlers::nav::{LinkCaps, NavEnv};
use crate::features::ide::hover::tests::{Temp, analyze};
use crate::features::ide::nav::{NavFile, NavTarget, item_targets};
use crate::features::stdlib::StdService;
use crate::features::{Analyzed, CancelToken, RequestCx, RequestError};
use crate::server::{ClientCaps, Settings};
use crate::text::lines::PositionEncoding;
use crate::text::uri::{UriMap, path_to_uri};

/// The root module: an interface, one that embeds it (D-1552), an empty
/// one, and their uses.
const MAIN: &str = "//! Interfaces and the types that satisfy them, in several modules.

import app::boxes
import app::hidden
import app::label
import app::point

/// What shows and measures.
pub interface Display {
  fn show(value: Self) -> String
  fn width(value: Self) -> Int
}

/// What shows in a frame.
pub interface Boxed: Display {
  fn border(value: Self) -> String
}

/// Nothing to provide.
pub interface Marker {}

/// What has a tag. Its name sorts after `app::point`'s `Sized`, so a
/// type's interfaces ordered by name alone put it second to last.
pub interface Tagged {
  fn tag(value: Self) -> String
}

fn shown<T: Display>(x: T) -> String {
  Display::show(x)
}

fn framed<T: Boxed>(x: T) -> String {
  let b = Boxed::border(x)
  let s = Boxed::show(x)
  \"{b}{s}{b}\"
}

fn printed<T: Show>(x: T) -> String {
  \"{x}\"
}

fn tagged<T: Tagged>(x: T) -> String {
  Tagged::tag(x)
}

fn main() {
  let p = point::Point { x: 1, y: 2 }
  let h = hidden::Hidden { n: 1 }
  assert shown(p) == printed(p)
  assert framed(p) == shown(label::Label { text: \"a\" })
  assert shown(boxes::Box { value: 1 }) == hidden::show(h)
  assert hidden::width(h) == point::doubled(p)
  assert tagged(p) == point::tag(p)
}
";

/// A point that satisfies the three interfaces of [`MAIN`] that have
/// functions and a `priv` one of its module.
const POINT: &str = "//! A point that shows, measures and frames itself.

/// What has a size, seen only in this module.
priv interface Sized {
  fn size(value: Self) -> Int
}

/// A point.
pub type Point {
  x: Int,
  y: Int,
}

pub fn show(p: Point) -> String {
  \"({p.x}, {p.y})\"
}

pub fn width(p: Point) -> Int {
  p.x
}

pub fn border(p: Point) -> String {
  \"|{p.y}|\"
}

pub fn size(p: Point) -> Int {
  p.y
}

pub fn tag(p: Point) -> String {
  \"p{p.x}\"
}

pub fn doubled(p: Point) -> Int {
  twice(p)
}

priv fn twice<T: Sized>(x: T) -> Int {
  Sized::size(x) * 2
}
";

/// A label that satisfies `Display`.
const LABEL: &str = "//! A label.

import std::string

/// A label.
pub type Label {
  text: String,
}

pub fn show(l: Label) -> String {
  l.text
}

pub fn width(l: Label) -> Int {
  string::length(l.text)
}
";

/// A generic box that satisfies `Display` when its element shows.
const BOXES: &str = "//! A box of anything.

/// A box of anything.
pub type Box<T> {
  value: T,
}

pub fn show<T: Show>(b: Box<T>) -> String {
  \"[{b.value}]\"
}

pub fn width<T>(_b: Box<T>) -> Int {
  1
}
";

/// A `pub` type whose functions are package-visible, so it satisfies
/// nothing (D-164).
const HIDDEN: &str = "//! A type whose functions are less visible than it.

/// Seen everywhere, while its functions are seen in the package only.
pub type Hidden {
  n: Int,
}

fn show(h: Hidden) -> String {
  \"{h.n}\"
}

fn width(h: Hidden) -> Int {
  h.n
}
";

/// The package of [`MAIN`] and its modules.
const MODULES: [(&str, &str); 5] = [
    ("main.cheby", MAIN),
    ("point.cheby", POINT),
    ("label.cheby", LABEL),
    ("boxes.cheby", BOXES),
    ("hidden.cheby", HIDDEN),
];

/// A package under a temporary root, `main.cheby` open.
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

    /// The package with `files` and the path dependency `geo`, whose
    /// root module is `dependency`.
    fn with_dependency(name: &str, files: &[(&str, &str)], dependency: &str) -> Self {
        let temp = Temp::package(name, files);
        let written = [
            (
                "cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeo = { path = \"geometry\" }\n",
            ),
            (
                "geometry/cheby.toml",
                "name = \"geometry\"\nversion = \"0.1.0\"\nkind = \"library\"\n",
            ),
            ("geometry/src/main.cheby", dependency),
        ];
        for (path, text) in written {
            let path = temp.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let main = files
            .iter()
            .find(|(file, _)| *file == "main.cheby")
            .map(|(_, text)| *text)
            .expect("a main");
        let analyzed = analyze(&temp.0, &[(temp.src("main.cheby"), main)]);
        Self { temp, analyzed }
    }

    /// Implementation at the `|` of `needle` in the module at `path`.
    fn at(&self, path: &str, needle: &str) -> Option<Vec<String>> {
        let found = at(&self.analyzed, path, needle, &CancelToken::new()).expect("no cancel");
        found.map(|targets| shown_all(&self.analyzed.snapshot, &self.temp.0, &targets))
    }
}

/// The module at `path`, such as `app::point` or `std::ops`.
fn view<'s>(snapshot: &'s Snapshot, path: &str) -> ModuleView<'s> {
    snapshot
        .all_modules()
        .find(|m| m.path().is_some_and(|p| p.to_string() == path))
        .unwrap_or_else(|| panic!("the module {path}"))
}

/// Implementation at the `|` of `needle` in the module at `path`.
fn at(
    analyzed: &Analyzed,
    path: &str,
    needle: &str,
    cancel: &CancelToken,
) -> Result<Option<Vec<NavTarget>>, RequestError> {
    let (module, offset) = cursor(&analyzed.snapshot, path, needle);
    Ok(implementation(analyzed, module, offset, cancel)?.map(|found| found.targets))
}

/// The module at `path` and the offset of the `|` of `needle`, which
/// must occur once in its text with the `|` removed.
fn cursor<'s>(snapshot: &'s Snapshot, path: &str, needle: &str) -> (ModuleView<'s>, u32) {
    let module = view(snapshot, path);
    let file = snapshot
        .table()
        .get(module.id())
        .and_then(|m| m.file)
        .expect("a file");
    let text = snapshot.source(file).expect("a text").text();
    let bar = needle.find('|').expect("a cursor");
    let plain = needle.replace('|', "");
    assert_eq!(text.matches(&plain).count(), 1, "`{plain}` occurs once");
    let start = text.find(&plain).expect("the needle");
    let offset = u32::try_from(start.checked_add(bar).unwrap()).unwrap();
    (module, offset)
}

/// Each target as `file name`, the file by its path below `root` or its
/// std display path, `name` the text it selects, or `file@0` for an
/// empty range at the start.
fn shown_all(snapshot: &Snapshot, root: &Path, targets: &[NavTarget]) -> Vec<String> {
    targets.iter().map(|t| shown(snapshot, root, t)).collect()
}

fn shown(snapshot: &Snapshot, root: &Path, target: &NavTarget) -> String {
    let file = match &target.file {
        NavFile::Std(display) => return format!("{display}@{}", target.name.start()),
        NavFile::Run(file) => *file,
    };
    let place = match snapshot.location(file).expect("a location") {
        // A dependency's path is canonical, so a root under a symbolic
        // link, as the temporary directory is on macOS, is read both ways.
        FileLocation::Package(path) | FileLocation::Dependency(path) => path
            .strip_prefix(root)
            .ok()
            .or_else(|| {
                path.strip_prefix(cheby_driver::canonicalize(root).ok()?)
                    .ok()
            })
            .expect("below the root")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        FileLocation::Std(display) => display.clone(),
        FileLocation::Synthetic => "<synthetic>".to_owned(),
    };
    let text = snapshot.source(file).expect("a text").text();
    assert!(
        target.full.contains_range(target.name),
        "{place}: {:?} holds {:?}",
        target.full,
        target.name
    );
    if target.name.is_empty() {
        assert_eq!(target.full, TextRange::empty(0), "{place}");
        return format!("{place}@{}", target.name.start());
    }
    let name = target.name.slice(text).expect("the name's text");
    format!("{place} {name}")
}

/// On an interface: the three types that satisfy it, each in its own
/// module, by module path (G2-Q4, D-2152). `Box<T>` is listed, though it
/// satisfies `Display` only when its element shows (D-064); `Hidden`,
/// whose functions are less visible than it (D-164), is absent.
#[test]
fn interface_lists_satisfiers() {
    let pkg = Pkg::new("impl_iface", &MODULES);
    assert_eq!(
        pkg.at("app", "pub interface Dis|play {").unwrap(),
        [
            "src/boxes.cheby Box",
            "src/label.cheby Label",
            "src/point.cheby Point"
        ]
    );
    // An embedding interface: only `Point` has `border`.
    assert_eq!(
        pkg.at("app", "pub interface Box|ed:").unwrap(),
        ["src/point.cheby Point"]
    );
    // The declaration of a type is its whole `TYPE_DECL`.
    let found = at(
        &pkg.analyzed,
        "app",
        "pub interface Box|ed:",
        &CancelToken::new(),
    )
    .unwrap()
    .unwrap();
    let point = found.first().expect("a target");
    let NavFile::Run(file) = point.file else {
        panic!("{point:?}");
    };
    let text = pkg.analyzed.snapshot.source(file).unwrap().text();
    let full = point.full.slice(text).unwrap();
    assert!(full.contains("type Point {"), "{full}");
    assert!(full.ends_with('}'), "{full}");
}

/// On an interface function: each satisfier's function at the same place
/// of `interface_fns`, which lists an embedded interface's functions
/// first (D-1552). `border` is `Boxed`'s third function, and its first
/// one of its own.
#[test]
fn interface_fn_lists_functions() {
    let pkg = Pkg::new("impl_iface_fn", &MODULES);
    assert_eq!(
        pkg.at("app", "fn bor|der(value: Self)").unwrap(),
        ["src/point.cheby border"]
    );
    assert_eq!(
        pkg.at("app", "fn wid|th(value: Self)").unwrap(),
        [
            "src/boxes.cheby width",
            "src/label.cheby width",
            "src/point.cheby width"
        ]
    );
    // `Boxed::show` names `Display`'s `show` through the embedding.
    assert_eq!(
        pkg.at("app", "Boxed::sh|ow(x)").unwrap(),
        [
            "src/boxes.cheby show",
            "src/label.cheby show",
            "src/point.cheby show"
        ]
    );
}

/// On a type: the interfaces it satisfies that the cursor's module can
/// name (G2-Q4, D-2152), by group, module path and name (D-2173), so
/// `Boxed` before `Display`, which `app` declares first. From `app`,
/// `Point` gives no `Sized`, its module's `priv` interface; from
/// `app::point` it does, after `app`'s `Tagged`, which a sort by name
/// alone would put after it. Never the builtin `Show`, which `Point`
/// satisfies and which has no place.
#[test]
fn type_lists_interfaces() {
    let pkg = Pkg::new("impl_type", &MODULES);
    assert_eq!(
        pkg.at("app", "point::Po|int { x").unwrap(),
        [
            "src/main.cheby Boxed",
            "src/main.cheby Display",
            "src/main.cheby Tagged"
        ]
    );
    assert_eq!(
        pkg.at("app::point", "pub type Po|int {").unwrap(),
        [
            "src/main.cheby Boxed",
            "src/main.cheby Display",
            "src/main.cheby Tagged",
            "src/point.cheby Sized"
        ]
    );
    // `Hidden` satisfies nothing that has a place: nothing found is
    // `None` (X §1.4), unlike an empty interface.
    assert_eq!(pkg.at("app::hidden", "pub type Hid|den {"), None);
}

/// A function, a local and a module answer `None`; an empty interface
/// answers an empty list (D-166), never `None` and never every type.
#[test]
fn function_none_and_empty_interface() {
    let pkg = Pkg::new("impl_none", &MODULES);
    assert_eq!(pkg.at("app", "fn sho|wn<"), None);
    assert_eq!(pkg.at("app", "let |p = "), None);
    assert_eq!(pkg.at("app", "import app::poi|nt"), None);
    assert_eq!(
        pkg.at("app", "pub interface Mar|ker"),
        Some(Vec::<String>::new())
    );
}

/// One generic function that serves several types is listed once, at the
/// first type it serves for: `count<T>` makes both `Alpha` and `Zed`
/// satisfy `Counted`.
#[test]
fn generic_function_listed_once() {
    let main = "//! What counts.

/// First by name.
pub type Alpha {
  n: Int,
}

/// Last by name.
pub type Zed {
  n: Int,
}

/// What counts.
pub interface Counted {
  fn count(value: Self) -> Int
}

/// Counts anything.
pub fn count<T>(_x: T) -> Int {
  1
}

fn main() {
  assert count(Alpha { n: 1 }) == count(Zed { n: 1 })
}
";
    let pkg = Pkg::new("impl_generic", &[("main.cheby", main)]);
    let types = pkg.at("app", "pub interface Coun|ted {").unwrap();
    assert_eq!(&types[..2], ["src/main.cheby Alpha", "src/main.cheby Zed"]);
    let fns = pkg.at("app", "fn cou|nt(value: Self)").unwrap();
    assert_eq!(
        fns.iter().filter(|f| *f == "src/main.cheby count").count(),
        1,
        "{fns:?}"
    );
}

/// On an alias, at its declaration and at a use, the interfaces of the
/// type it names by its head, as hover answers (D-2173); an alias of a
/// tuple names no declared type and answers `None`.
#[test]
fn alias_answers_as_its_head_type() {
    let main = "//! Levels and their other names.

/// What shows and measures.
pub interface Display {
  fn show(value: Self) -> String
  fn width(value: Self) -> Int
}

/// A level.
pub type Level {
  n: Int,
}

/// Another name for a level.
pub type Grade = Level

/// Two numbers.
type Span = (Int, Int)

pub fn show(l: Level) -> String {
  \"{l.n}\"
}

pub fn width(l: Level) -> Int {
  l.n
}

fn main() {
  let g: Grade = Level { n: 1 }
  let s: Span = (1, 2)
  let (first, _) = s
  assert width(g) == first
}
";
    let pkg = Pkg::new("impl_alias", &[("main.cheby", main)]);
    assert_eq!(
        pkg.at("app", "pub type Gr|ade = Level").unwrap(),
        ["src/main.cheby Display"]
    );
    assert_eq!(
        pkg.at("app", "let g: Gr|ade").unwrap(),
        ["src/main.cheby Display"]
    );
    assert_eq!(pkg.at("app", "type Sp|an = "), None);
    assert_eq!(pkg.at("app", "let s: Sp|an"), None);
}

/// At an operator, which has no identifier, implementation picks the
/// implicit occurrence as definition does (D-2173): at `a > b` with
/// `T: ops::Compare`, each satisfier's `compare`, the package's first.
#[test]
fn operator_lists_compare_functions() {
    let main = "//! Points that compare.

import std::int
import std::ops

/// A point.
pub type Point {
  x: Int,
}

pub fn compare(a: Point, b: Point) -> Order {
  int::compare(a.x, b.x)
}

fn larger<T: ops::Compare>(a: T, b: T) -> T {
  case a > b {
    True => a
    False => b
  }
}

fn main() {
  assert larger(Point { x: 1 }, Point { x: 2 }).x == 2
}
";
    let pkg = Pkg::new("impl_operator", &[("main.cheby", main)]);
    let found = pkg.at("app", "case a |> b").unwrap();
    assert_eq!(
        found.first().map(String::as_str),
        Some("src/main.cheby compare")
    );
    assert!(
        found.iter().any(|t| t == "std/int.cheby compare"),
        "{found:?}"
    );
    assert!(found.iter().all(|t| t.ends_with(" compare")), "{found:?}");
}

/// A builtin type goes to its home module's file at offset 0, as
/// definition goes there (X §2.2): `Map`, with `map::size`, satisfies
/// the package's `Sized` (D-447).
#[test]
fn builtin_type_goes_home() {
    let main = "//! What has a size.

import std::map

/// What has a size.
pub interface Sized {
  fn size(value: Self) -> Int
}

fn main() {
  let m = map::from_list([(1, 2)])
  assert map::size(m) == 1
}
";
    let pkg = Pkg::new("impl_builtin", &[("main.cheby", main)]);
    let found = pkg.at("app", "pub interface S|ized").unwrap();
    assert!(found.iter().any(|t| t == "std/map.cheby@0"), "{found:?}");
    // On the interface function, `map::size` itself.
    let fns = pkg.at("app", "fn si|ze(value: Self)").unwrap();
    assert!(fns.iter().any(|t| t == "std/map.cheby size"), "{fns:?}");
}

/// The root module of the path dependency `geo`: an interface and a type
/// that satisfies it.
const GEOMETRY: &str = "//! Shapes.

/// What has an area.
pub interface Shape {
  fn area(shape: Self) -> Float
}

/// A disk.
pub exposed type Disk {
  radius: Float,
}

pub fn area(d: Disk) -> Float {
  d.radius * d.radius * 3.0
}
";

/// A dependency's type goes to its file, after the package's own types
/// (G2-Q4, D-2152; R-22), and a dependency's type lists the package's
/// interface, then the dependency's (D-2173): `Surface` before `Shape`,
/// against their names' order.
#[test]
fn dependency_type_goes_to_its_file() {
    let main = "//! A square, a shape of the dependency.

import geo

/// What has an area.
pub interface Surface {
  fn area(shape: Self) -> Float
}

/// A square.
pub type Square {
  side: Float,
}

pub fn area(s: Square) -> Float {
  s.side * s.side
}

fn main() {
  assert geo::area(geo::Disk { radius: 1.0 }) == area(Square { side: 1.0 })
}
";
    let pkg = Pkg::with_dependency("impl_dep", &[("main.cheby", main)], GEOMETRY);
    assert_eq!(
        pkg.at("app", "pub interface Surf|ace").unwrap(),
        ["src/main.cheby Square", "geometry/src/main.cheby Disk"]
    );
    assert_eq!(
        pkg.at("app", "geo::Di|sk {").unwrap(),
        ["src/main.cheby Surface", "geometry/src/main.cheby Shape"]
    );
}

/// The std base's snapshot, which a request on an opened std document
/// reads (A §6.3): implementation on std's `ops::Compare` lists std's
/// types and the builtin ones, with no panic and no package (R-22).
#[test]
fn std_document() {
    let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
    let analyzed = Analyzed::new(Arc::clone(base.snapshot()));
    let found = at(
        &analyzed,
        "std::ops",
        "pub interface Comp|are {",
        &CancelToken::new(),
    )
    .expect("no cancel")
    .expect("an answer");
    let shown: Vec<String> = found
        .iter()
        .map(|t| shown(&analyzed.snapshot, Path::new(""), t))
        .collect();
    assert!(shown.iter().any(|t| t == "std/int.cheby@0"), "{shown:?}");
    assert!(
        shown.iter().any(|t| t == "std/log.cheby Level"),
        "{shown:?}"
    );
    assert!(shown.iter().all(|t| t.starts_with("std/")), "{shown:?}");
}

/// A cancelled request stops.
#[test]
fn cancelled() {
    let pkg = Pkg::new("impl_cancel", &MODULES);
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(at(&pkg.analyzed, "app", "pub interface Dis|play {", &cancel).is_err());
}

/// A variant named as its type is two name tokens and two symbols, so it
/// answers `None` as any variant does, at its declaration, in an
/// expression and in a pattern; the type's own name lists `Sized` (X §1.5).
#[test]
fn variant_named_as_its_type() {
    let main = "//! A type whose one variant has its name.

/// What has a size.
pub interface Sized {
  fn size(value: Self) -> Int
}

/// An id.
pub type Id {
  Id(Int),
}

pub fn size(id: Id) -> Int {
  case id {
    Id(n) => n
  }
}

fn main() {
  assert size(Id(2)) == 2
}
";
    let pkg = Pkg::new("impl_variant", &[("main.cheby", main)]);
    assert_eq!(
        pkg.at("app", "pub type I|d {").unwrap(),
        ["src/main.cheby Sized"]
    );
    assert_eq!(pkg.at("app", "  I|d(Int),"), None);
    assert_eq!(pkg.at("app", "size(I|d(2))"), None);
    assert_eq!(pkg.at("app", "    I|d(n) =>"), None);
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

/// A target in a file the run keeps no tree of, such as std's, is parsed
/// for its declaration, and a cancelled request stops before the parse.
#[test]
fn cancelled_before_a_target_parse() {
    let main = "//! Sizes of maps.

import std::map

fn main() {
  assert map::size(map::from_list([(1, 2)])) == 1
}
";
    let pkg = Pkg::new("impl_cancel_parse", &[("main.cheby", main)]);
    let snapshot = &*pkg.analyzed.snapshot;
    let size = item(snapshot, "std::map", Namespace::Value, "size");
    let cancel = CancelToken::new();
    let found = item_targets(&pkg.analyzed, size, &cancel).expect("no cancel");
    assert_eq!(
        shown_all(snapshot, &pkg.temp.0, &found),
        ["std/map.cheby size"]
    );
    let [target] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert!(target.full != target.name, "{target:?}");
    cancel.cancel();
    assert!(item_targets(&pkg.analyzed, size, &cancel).is_err());
}

/// A std file is parsed once per snapshot, whatever the number of
/// requests and targets that lie in it (plan §5): the memo holds one
/// tree for `std/map.cheby`, and the second answer is the first.
#[test]
fn std_file_parsed_once_per_snapshot() {
    let main = "//! Sizes of maps.

import std::map

fn main() {
  assert map::size(map::from_list([(1, 2)])) == 1
}
";
    let pkg = Pkg::new("impl_tree_memo", &[("main.cheby", main)]);
    let snapshot = &*pkg.analyzed.snapshot;
    let size = item(snapshot, "std::map", Namespace::Value, "size");
    let from_list = item(snapshot, "std::map", Namespace::Value, "from_list");
    let cancel = CancelToken::new();
    assert_eq!(pkg.analyzed.memo.trees.len(), 0);
    let first = item_targets(&pkg.analyzed, size, &cancel).expect("no cancel");
    assert_eq!(pkg.analyzed.memo.trees.len(), 1);
    let again = item_targets(&pkg.analyzed, size, &cancel).expect("no cancel");
    let other = item_targets(&pkg.analyzed, from_list, &cancel).expect("no cancel");
    assert_eq!(pkg.analyzed.memo.trees.len(), 1);
    assert_eq!(first, again);
    assert_eq!(
        shown_all(snapshot, &pkg.temp.0, &other),
        ["std/map.cheby from_list"]
    );
}

/// An interface that only std and builtin types satisfy.
const STD_ONLY: &str = "//! What has a size, in std only.

import std::heap
import std::map

/// What has a size.
pub interface Sized {
  fn size(value: Self) -> Int
}

fn main() {
  let h = heap::from_list([1])
  assert heap::size(h) == map::size(map::from_list([(1, 2)]))
}
";

/// The handler's answer at `Sized` in [`STD_ONLY`], with `links` and the
/// std directory `std_dir`.
fn handled(pkg: &Pkg, links: bool, std_dir: Option<&Path>) -> Value {
    let uri = path_to_uri(&pkg.temp.src("main.cheby")).unwrap();
    let line = STD_ONLY
        .lines()
        .position(|l| l.starts_with("pub interface Sized"))
        .unwrap();
    let params = json!({
        "textDocument": { "uri": uri.as_str() },
        "position": { "line": line, "character": 16 },
    });
    let settings = Settings::default();
    let caps = ClientCaps::default();
    let cancel = CancelToken::new();
    let cx = RequestCx {
        settings: &settings,
        caps: &caps,
        encoding: PositionEncoding::Utf16,
        cancel: &cancel,
        std: &StdService::none(),
        uris: &UriMap::new(),
        constants: None,
        memory: crate::features::MemoryByRoot::new(),
        reports: None,
    };
    let env = NavEnv {
        links: LinkCaps {
            definition: links,
            declaration: links,
            type_definition: links,
            implementation: links,
        },
        std_dir,
    };
    handler(&cx, &pkg.analyzed, params, &env)
        .expect("an answer")
        .value
}

/// Targets that all lie in std, with no std directory to name them, are
/// nothing found: `null` (X §1.4), not `[]`, which only an empty
/// interface answers (D-166). With a std directory the same request lists
/// them, as links or as locations.
#[test]
fn handler_answers_null_when_no_target_converts() {
    let pkg = Pkg::new("impl_no_std_dir", &[("main.cheby", STD_ONLY)]);
    for links in [true, false] {
        assert_eq!(handled(&pkg, links, None), Value::Null, "links {links}");
    }
    let std_dir = std::env::temp_dir().join("implementation-tests-std");
    for (links, key) in [(true, "targetUri"), (false, "uri")] {
        let value = handled(&pkg, links, Some(&std_dir));
        let Value::Array(items) = &value else {
            panic!("{value}");
        };
        assert!(items.len() >= 2, "{value}");
        assert!(items.iter().all(|item| item.get(key).is_some()), "{value}");
    }
}
