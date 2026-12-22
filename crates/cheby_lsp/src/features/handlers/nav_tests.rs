//! Tests of the navigation handlers on one package, in the three states
//! of the plan (W7): clean text, a type error and a grammar error. Each
//! answer is written as `file line:col-line:col`, lines and columns from 0
//! as the protocol counts them, files relative to the package's `src/`
//! or to the std directory.
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use cheby_driver::analysis::{
    DefId, Globals, Namespace, Overlay, OverlayFile, PackageKind, Session, SessionConfig,
};
use serde_json::{Value, json};

use super::{
    LinkCaps, NavEnv, declaration, definition, document_highlight, references, type_definition,
};
use crate::features::ide::nav;
use crate::features::ide::satisfaction::provided_by;
use crate::features::{Analyzed, CancelToken, HandlerOutput, RequestCx, RequestError};
use crate::server::{ClientCaps, Settings};
use crate::text::lines::PositionEncoding;
use crate::text::uri::{normalize, path_to_uri};

/// The std directory the tests name, absolute on every platform, so a
/// std file under it has a URI on Windows too. Nothing is read from it.
fn std_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| std::env::temp_dir().join("nav-tests-std"))
}

/// A package in a fresh temporary directory, removed on drop.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Temp {
    /// The package `app` with these files under `src/`.
    fn package(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("cheby_lsp_nav_{}_{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        for (path, text) in files {
            std::fs::write(dir.join("src").join(path), text).unwrap();
        }
        Self(normalize(&std::path::absolute(&dir).unwrap()))
    }

    fn src(&self, file: &str) -> PathBuf {
        self.0.join("src").join(file)
    }
}

const SHAPES: &str = "//! Shapes.

/// A point.
pub type Point {
  x: Int,
  y: Int,
}

pub fn add(a: Point, b: Point) -> Point {
  Point { x: a.x + b.x, y: a.y + b.y }
}

pub fn show(p: Point) -> String {
  \"({p.x}, {p.y})\"
}
";

const MAIN: &str = "//! Root.

import std::io

import app::shapes
import app::shapes::{Point as P}

fn main() {
  let p = P { x: 1, y: 2 }
  let q = shapes::add(p, p) + p
  let P { x, y } = q
  io::println(\"{x} {q} {y}\")
}
";

/// The package of [`SHAPES`] and `main`, with `main` open.
struct Case {
    temp: Temp,
    analyzed: Analyzed,
}

impl Case {
    fn new(name: &str, main: &str) -> Self {
        Self::of(name, SHAPES, main)
    }

    /// The package of `shapes` and `main`, with `main` open.
    fn of(name: &str, shapes: &str, main: &str) -> Self {
        let temp = Temp::package(name, &[("shapes.cheby", shapes), ("main.cheby", main)]);
        let mut session = Session::new(SessionConfig {
            root: temp.0.clone(),
            kind: PackageKind::Package,
            target: None,
            globals: Arc::new(Globals::new()),
        });
        let overlay = Overlay {
            files: [(
                temp.src("main.cheby"),
                OverlayFile {
                    text: Arc::from(main),
                    version: 1,
                    stamp: 1,
                },
            )]
            .into_iter()
            .collect(),
        };
        let live = session.analyze_live(&overlay).expect("a run");
        let analyzed = Analyzed::new(live.snapshot.expect("a snapshot"));
        Self { temp, analyzed }
    }

    /// The params of a position request at `line:col` of `file`.
    fn at(&self, file: &str, line: u32, col: u32) -> Value {
        let uri = path_to_uri(&self.temp.src(file)).unwrap();
        json!({
            "textDocument": { "uri": uri.as_str() },
            "position": { "line": line, "character": col },
            "context": { "includeDeclaration": true },
        })
    }

    /// Runs `handler` with `links` and writes its locations as text.
    fn run(&self, handler: Handler, links: bool, params: Value) -> Vec<String> {
        let output = self.output(handler, links, params);
        self.show(&output.value)
    }

    fn output(&self, handler: Handler, links: bool, params: Value) -> HandlerOutput {
        let settings = Settings::default();
        let caps = ClientCaps::default();
        let cancel = CancelToken::new();
        let cx = RequestCx {
            settings: &settings,
            caps: &caps,
            encoding: PositionEncoding::Utf16,
            cancel: &cancel,
            std: &crate::features::stdlib::StdService::none(),
            uris: &crate::text::uri::UriMap::new(),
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
            std_dir: Some(std_dir()),
        };
        handler(&cx, &self.analyzed, params, &env).expect("an answer")
    }

    /// A location, link or highlight as `file line:col-line:col`, with a
    /// link's origin after `<-` and a highlight's kind after it.
    fn show(&self, value: &Value) -> Vec<String> {
        let items = match value {
            Value::Null => return Vec::new(),
            Value::Array(items) => items.clone(),
            one => vec![one.clone()],
        };
        items
            .iter()
            .map(|item| {
                if let Some(uri) = item.get("targetUri") {
                    format!(
                        "{} {} <- {}",
                        self.file(uri),
                        range(&item["targetSelectionRange"]),
                        range(&item["originSelectionRange"])
                    )
                } else if let Some(uri) = item.get("uri") {
                    format!("{} {}", self.file(uri), range(&item["range"]))
                } else {
                    format!("{} {}", range(&item["range"]), item["kind"])
                }
            })
            .collect()
    }

    /// A URI as a path relative to `src/` or the std directory.
    fn file(&self, uri: &Value) -> String {
        let uri: lsp_types::Uri = uri.as_str().unwrap().parse().unwrap();
        let path = crate::text::uri::uri_to_path(&uri).unwrap();
        let src = self.temp.0.join("src");
        let shown = path
            .strip_prefix(&src)
            .or_else(|_| path.strip_prefix(std_dir()))
            .unwrap_or(&path);
        shown.to_string_lossy().replace('\\', "/")
    }
}

type Handler =
    fn(&RequestCx<'_>, &Analyzed, Value, &NavEnv<'_>) -> Result<HandlerOutput, RequestError>;

fn range(range: &Value) -> String {
    let p = |at: &Value| format!("{}:{}", at["line"], at["character"]);
    format!("{}-{}", p(&range["start"]), p(&range["end"]))
}

/// The line and column, from 0, of the first `needle` in std's
/// `module`, which is ASCII before it.
fn in_std(module: &str, needle: &str) -> (usize, usize) {
    let source = cheby_driver::std_lib::STD_MODULES
        .iter()
        .find(|m| m.path == module)
        .unwrap()
        .source;
    let (before, _) = source.split_once(needle).unwrap();
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap().len();
    (line, col)
}

#[test]
fn link_caps_follow_each_method() {
    let params = json!({ "capabilities": { "textDocument": {
        "definition": { "linkSupport": true },
        "typeDefinition": { "linkSupport": "yes" },
        "implementation": { "linkSupport": true },
    } } });
    let caps = LinkCaps::from_params(&params);
    assert_eq!(
        caps,
        LinkCaps {
            definition: true,
            declaration: false,
            type_definition: false,
            implementation: true,
        }
    );
    assert_eq!(LinkCaps::from_params(&json!({})), LinkCaps::default());
}

#[test]
fn definition_on_clean_text() {
    let case = Case::new("clean", MAIN);
    let def = |line, col| case.run(definition, false, case.at("main.cheby", line, col));
    // An alias's use leads to its `as` name.
    assert_eq!(def(8, 10), ["main.cheby 5:30-5:31"]);
    // An item in another module.
    assert_eq!(def(9, 19), ["shapes.cheby 8:7-8:10"]);
    // `+` leads to the function it calls (D-1353).
    assert_eq!(def(9, 28), ["shapes.cheby 8:7-8:10"]);
    // A module, at its start.
    assert_eq!(def(9, 12), ["shapes.cheby 0:0-0:0"]);
    // A field of a record expression.
    assert_eq!(def(8, 14), ["shapes.cheby 4:2-4:3"]);
    // A punned field of a pattern is its binding (D-1392).
    assert_eq!(def(10, 10), ["main.cheby 10:10-10:11"]);
    // The name in `{x}`, and the braces of `{q}`, which call `show`.
    assert_eq!(def(11, 16), ["main.cheby 10:10-10:11"]);
    assert_eq!(def(11, 19), ["shapes.cheby 12:7-12:11"]);
    // Into std: the materialized file (D-1369).
    assert_eq!(def(11, 3), ["std/io.cheby 0:0-0:0"]);
    let (line, col) = in_std("io", "println(text");
    assert_eq!(
        def(11, 8),
        [format!(
            "std/io.cheby {line}:{col}-{line}:{}",
            col.saturating_add(7)
        )]
    );
    // An import's module path segment, and nothing on a keyword.
    assert_eq!(def(4, 13), ["shapes.cheby 0:0-0:0"]);
    assert_eq!(def(8, 3), Vec::<String>::new());
}

#[test]
fn links_carry_the_origin_and_the_declaration() {
    let case = Case::new("links", MAIN);
    let params = case.at("main.cheby", 9, 19);
    let output = case.output(definition, true, params);
    assert_eq!(
        case.show(&output.value),
        ["shapes.cheby 8:7-8:10 <- 9:18-9:21"]
    );
    // The target range is the whole function.
    assert_eq!(range(&output.value[0]["targetRange"]), "8:0-10:1");
    let braces = case.run(definition, true, case.at("main.cheby", 11, 19));
    assert_eq!(braces, ["shapes.cheby 12:7-12:11 <- 11:19-11:22"]);
}

#[test]
fn declaration_and_type_definition() {
    let case = Case::new("decl", MAIN);
    // `add` satisfies `Add`, so its declaration is `Add`'s function.
    let (line, col) = in_std("ops", "add(a: Self");
    assert_eq!(
        case.run(declaration, false, case.at("shapes.cheby", 8, 8)),
        [format!(
            "std/ops.cheby {line}:{col}-{line}:{}",
            col.saturating_add(3)
        )]
    );
    // Any other name: the definition.
    assert_eq!(
        case.run(declaration, false, case.at("main.cheby", 9, 6)),
        ["main.cheby 9:6-9:7"]
    );
    // The type of a local, of a field, and of a function's signature.
    let ty = |line, col| case.run(type_definition, false, case.at("main.cheby", line, col));
    assert_eq!(ty(9, 6), ["shapes.cheby 3:9-3:14"]);
    assert_eq!(ty(10, 10), ["std/int.cheby 0:0-0:0"]);
    assert_eq!(ty(9, 19), ["shapes.cheby 3:9-3:14"]);
    // A literal, through its expression's type.
    assert_eq!(ty(8, 17), ["std/int.cheby 0:0-0:0"]);
}

#[test]
fn references_and_highlights() {
    let case = Case::new("refs", MAIN);
    let mut at = case.at("main.cheby", 8, 6);
    assert_eq!(
        case.run(references, false, at.clone()),
        [
            "main.cheby 8:6-8:7",
            "main.cheby 9:22-9:23",
            "main.cheby 9:25-9:26",
            "main.cheby 9:30-9:31",
        ]
    );
    at["context"]["includeDeclaration"] = json!(false);
    assert_eq!(case.run(references, false, at).len(), 3);
    // A function: its uses across modules and the operator that calls it.
    let mut add = case.at("shapes.cheby", 8, 8);
    add["context"]["includeDeclaration"] = json!(false);
    assert_eq!(
        case.run(references, false, add),
        ["main.cheby 9:18-9:21", "main.cheby 9:28-9:29"]
    );
    // A clean package: nothing logged.
    let output = case.output(references, false, case.at("main.cheby", 8, 6));
    assert_eq!(output.effects, []);
    // A local: written at its binding, read in a path and in `{q}`.
    assert_eq!(
        case.run(document_highlight, false, case.at("main.cheby", 9, 6)),
        ["9:6-9:7 3", "10:19-10:20 2", "11:20-11:21 2"]
    );
    // The braces of `{q}` call `show`: an implicit occurrence is text.
    assert_eq!(
        case.run(document_highlight, false, case.at("main.cheby", 11, 19)),
        ["11:19-11:22 1"]
    );
}

#[test]
fn navigation_on_a_type_error() {
    let main = "//! Root.

import app::shapes

fn main() {
  let p = shapes::Point { x: 1, y: 2 }
  let n: Int = p
  let m = undefined + n
  assert shapes::add(p, p).x == n
}
";
    let case = Case::new("type_error", main);
    let def = |line, col| case.run(definition, false, case.at("main.cheby", line, col));
    // Names around the errors still resolve.
    assert_eq!(def(6, 15), ["main.cheby 5:6-5:7"]);
    assert_eq!(def(8, 18), ["shapes.cheby 8:7-8:10"]);
    assert_eq!(def(8, 28), ["shapes.cheby 4:2-4:3"]);
    // An unresolved name has no definition.
    assert_eq!(def(7, 10), Vec::<String>::new());
    assert_eq!(
        case.run(references, false, case.at("main.cheby", 6, 6)),
        [
            "main.cheby 6:6-6:7",
            "main.cheby 7:22-7:23",
            "main.cheby 8:32-8:33"
        ]
    );
    // No unknown name has the text `n`, so the list is whole (F §5.5).
    let output = case.output(references, false, case.at("main.cheby", 6, 6));
    assert!(output.effects.is_empty(), "{:?}", output.effects);
}

#[test]
fn navigation_on_a_grammar_error() {
    let main = "//! Root.

import app::shapes

fn main() {
  let p = shapes::Point { x: 1, y: 2 }
  let q = shapes::add(p, p)
  let r = q q
}
";
    let case = Case::new("grammar_error", main);
    let def = |line, col| case.run(definition, false, case.at("main.cheby", line, col));
    assert_eq!(def(6, 22), ["main.cheby 5:6-5:7"]);
    assert_eq!(def(6, 18), ["shapes.cheby 8:7-8:10"]);
    assert_eq!(
        case.run(document_highlight, false, case.at("main.cheby", 5, 6)),
        ["5:6-5:7 3", "6:22-6:23 2", "6:25-6:26 2"]
    );
    let output = case.output(references, false, case.at("shapes.cheby", 8, 8));
    assert_eq!(
        case.show(&output.value),
        ["main.cheby 6:18-6:21", "shapes.cheby 8:7-8:10"]
    );
    // The second `q` is in an `ERROR` node and cannot be placed, so
    // references of `q` answer what they have and log that they may be
    // partial (F §5.5).
    let output = case.output(references, false, case.at("main.cheby", 6, 6));
    assert_eq!(
        case.show(&output.value),
        ["main.cheby 6:6-6:7", "main.cheby 7:10-7:11"]
    );
    assert_eq!(output.effects.len(), 1, "{:?}", output.effects);
}

/// The shared conversions of `doc` (G1 plan §1.3) through `references`:
/// the open document counts its BOM and the closed one hides it (D-1368),
/// CRLF ends one line, and columns count UTF-16 units after `é` and `😀`,
/// both for the request's position and for every location.
#[test]
fn locations_keep_the_bom_line_and_column_rules() {
    let shapes = "\u{feff}pub fn add(a: Int, b: Int) -> Int {\r\n  a + b\r\n}\r\n\r\npub fn twice(a: Int) -> Int {\r\n  add(a, a)\r\n}\r\n";
    let main = "\u{feff}import app::shapes::{add}\r\n\r\nfn main() {\r\n  let _ = (\"é😀\", add(1, 2))\r\n}\r\n";
    let case = Case::of("bom_crlf", shapes, main);
    let expected = [
        "main.cheby 0:22-0:25",
        "main.cheby 3:18-3:21",
        "shapes.cheby 0:7-0:10",
        "shapes.cheby 5:2-5:5",
    ];
    // From the closed file's declaration, after its hidden BOM.
    assert_eq!(
        case.run(references, false, case.at("shapes.cheby", 0, 7)),
        expected
    );
    // From the open file, after its counted BOM and after `😀`.
    assert_eq!(
        case.run(references, false, case.at("main.cheby", 0, 22)),
        expected
    );
    assert_eq!(
        case.run(references, false, case.at("main.cheby", 3, 18)),
        expected
    );
    assert_eq!(
        case.run(definition, false, case.at("main.cheby", 3, 19)),
        ["shapes.cheby 0:7-0:10"]
    );
}

/// The line and column, from 0, of the first `needle` in `text`.
fn position(text: &str, needle: &str) -> (u32, u32) {
    let (before, _) = text.split_once(needle).unwrap();
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap().len();
    (u32::try_from(line).unwrap(), u32::try_from(col).unwrap())
}

/// `declaration` reads what hover reads (G2-Q5, D-2153; P-4): on
/// `int::compare`, which makes the builtin `Int` homed at `std::int`
/// satisfy `ops::Compare`, it answers `compare` of `ops::Compare`, where the
/// scan of the type items of `std::int` alone answered the definition. On
/// `list::show`, which provides only the builtin `Show`'s `show`, the
/// definition (D-1478); on an `@external` such as `string::compare`, the
/// definition too (X §2.3).
#[test]
fn declaration_on_int_compare() {
    let main = "//! Root.

import std::int
import std::list
import std::string

fn main() {
  let a = int::compare(1, 2)
  let b = string::compare(\"a\", \"b\")
  let c = list::show([1])
  assert a == b
  assert c == \"[1]\"
}
";
    let case = Case::new("decl_int", main);
    let at = |needle: &str| {
        let (line, col) = position(main, needle);
        case.run(declaration, false, case.at("main.cheby", line, col))
    };
    let std_range = |module: &str, needle: &str, len: usize| {
        let (line, col) = in_std(module, needle);
        format!(
            "std/{module}.cheby {line}:{col}-{line}:{}",
            col.saturating_add(len)
        )
    };
    assert_eq!(
        at("compare(1, 2)"),
        [std_range("ops", "compare(a: Self", "compare".len())]
    );
    assert_eq!(
        at("show([1])"),
        [std_range("list", "show<T: Show>(xs", "show".len())]
    );
    assert_eq!(
        at("compare(\"a\""),
        [std_range("string", "compare(a: String", "compare".len())]
    );
}

/// Rename's notes keep their own scan (G2-Q5, D-2153; P-3):
/// `nav::provisions` on `shapes::add` lists the `priv` interface of
/// another module that `Point` satisfies, which `provided_by`, computed from
/// `Point`'s module, leaves out, so `declaration` answers `ops::Add`'s `add`
/// alone.
#[test]
fn provisions_keep_private_interfaces() {
    let main = "//! Root.

import app::shapes

/// Summed in this module only.
priv interface Summed {
  fn add(a: Self, b: Self) -> Self
}

fn main() {
  let p = shapes::Point { x: 1, y: 2 }
  assert shapes::add(p, p).x == 2
}
";
    let case = Case::new("provisions", main);
    let snapshot = &*case.analyzed.snapshot;
    let shapes = snapshot
        .file_of(&case.temp.src("shapes.cheby"))
        .and_then(|file| snapshot.module_at(file))
        .expect("the shapes module");
    let names = &snapshot.globals().names;
    let add = shapes
        .interface()
        .and_then(|iface| iface.lookup(Namespace::Value, names.lookup("add")?))
        .map(|index| DefId::new(shapes.id(), index))
        .expect("add");
    let name = |def: DefId| {
        let iface = snapshot.interfaces().get(def.module).unwrap();
        names.get(iface.item(def.index).unwrap().name)
    };
    let mut kept: Vec<&str> = nav::provisions(snapshot, shapes, add)
        .into_iter()
        .map(|p| name(p.interface))
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, ["Add", "Summed"]);
    let shared: Vec<&str> = provided_by(&case.analyzed, shapes, add)
        .into_iter()
        .map(|p| name(p.iface))
        .collect();
    assert_eq!(shared, ["Add"]);
    let (line, col) = in_std("ops", "add(a: Self");
    assert_eq!(
        case.run(declaration, false, case.at("shapes.cheby", 8, 8)),
        [format!(
            "std/ops.cheby {line}:{col}-{line}:{}",
            col.saturating_add(3)
        )]
    );
}

/// `declaration` keeps only interfaces the cursor's module can name
/// (G2-Q4, D-2152): `Rope` satisfies `shapes`'s `priv` interface
/// `Sized` through `size`, so from `shapes` it answers `Sized`'s `size`,
/// and from `main`, which cannot name `Sized`, the definition of `size`.
#[test]
fn declaration_skips_unnameable_interfaces() {
    let shapes = "//! Ropes, with a private interface.

/// Measured.
priv interface Sized {
  fn size(value: Self) -> Int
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

import app::shapes

fn main() {
  assert shapes::size(shapes::Rope { length: 1 }) == 1
}
";
    let case = Case::of("decl_unnameable", shapes, main);
    let place = |needle: &str| {
        let (line, col) = position(shapes, needle);
        format!("shapes.cheby {line}:{col}-{line}:{}", col.saturating_add(4))
    };
    let (line, col) = position(main, "size(shapes");
    assert_eq!(
        case.run(declaration, false, case.at("main.cheby", line, col)),
        [place("size(r: Rope")]
    );
    let (line, col) = position(shapes, "size(r: Rope");
    assert_eq!(
        case.run(declaration, false, case.at("shapes.cheby", line, col)),
        [place("size(value: Self")]
    );
}
