//! `cheby doc <path>` end to end (§13.10, D-1947): the built binary looks
//! modules and items up in std from any directory, and in a package and
//! its path dependency by the paths the package imports them with. Without
//! a path, it writes the package's HTML pages (D-2440, D-2441).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};
use serde_json::Value;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// A library with an opaque type, an exposed one, documented functions and
/// a package-visible helper.
const GEOMETRY: &str = "//! Shapes and their areas.

/// A shape. Its variants are hidden.
pub type Shape {
  Square(Int),
  Circle(Int),
}

/// A point, with its fields in view.
pub exposed type Point {
  x: Int,
  y: Int,
}

/// Makes a square with sides of `side`.
pub fn square(side: Int) -> Shape {
  Square(side)
}

/// The area of `shape`. Circles are rounded down.
pub fn area(shape: Shape) -> Int {
  case shape {
    Square(side) => side * side
    Circle(radius) => scaled(radius)
  }
}

fn scaled(radius: Int) -> Int {
  radius * radius * 3
}
";

const MAIN: &str = "//! The program.

import geo

import app::util

fn main() {
  assert util::twice(geo::area(geo::square(2))) == 8
}
";

const UTIL: &str = "//! Small helpers.

/// Twice `n`.
fn twice(n: Int) -> Int {
  doubled(n)
}

priv fn doubled(n: Int) -> Int {
  n + n
}
";

/// A directory with the package `app`, which depends on the library
/// `geometry` next to it under the key `geo`, and a build cache.
struct Packages {
    dir: FreshDir,
    cache: FreshDir,
}

impl Packages {
    fn new() -> Self {
        let packages = Self {
            dir: FreshDir::create("cli-doc").unwrap(),
            cache: FreshDir::create("cli-doc-cache").unwrap(),
        };
        for (file, text) in [
            (
                "geometry/cheby.toml",
                "name = \"geometry\"\nversion = \"0.1.0\"\nkind = \"library\"\n",
            ),
            ("geometry/src/main.cheby", GEOMETRY),
            (
                "app/cheby.toml",
                "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeo = { path = \"../geometry\" }\n",
            ),
            ("app/src/main.cheby", MAIN),
            ("app/src/util.cheby", UTIL),
        ] {
            let path = packages.dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        packages
    }

    /// `cheby doc` with `args` in the package `package`.
    fn doc(&self, package: &str, args: &[&str]) -> RunOutput {
        doc_in(&self.dir.path().join(package), self.cache.path(), args)
    }
}

fn doc_in(dir: &Path, cache: &Path, args: &[&str]) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    cmd.args(["--color=never", "doc"])
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env(CACHE_ENV, cache);
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// `cheby doc` outside any package.
fn std_doc(args: &[&str]) -> RunOutput {
    let dir = FreshDir::create("cli-doc-std").unwrap();
    let cache = FreshDir::create("cli-doc-cache").unwrap();
    doc_in(dir.path(), cache.path(), args)
}

/// Std answers from any directory: an item with its whole doc comment, by
/// its full path or without `std::`.
#[test]
fn a_std_item_in_full() {
    let expected = "std::list::map

pub fn map<T, U>(xs: List<T>, f: fn(T) -> U) -> List<U>

  Returns the results of calling `f` on each element, in order.

  ```cheby
  import std::string

  assert list::map([1, 2, 3], fn(n) { n * 10 }) == [10, 20, 30]
  assert list::map([\"a\", \"bc\"], string::length) == [1, 2]
  ```
";
    for path in ["std::list::map", "list::map"] {
        let out = std_doc(&[path]);
        assert_eq!(out.status, Some(0), "{}", out.stderr);
        assert_eq!(out.stderr, "");
        assert_eq!(out.stdout, expected, "{path}");
    }
}

/// A module is its doc comment, then each item's signature with the first
/// sentence of its doc comment, and `std` lists std's modules.
#[test]
fn a_std_module_in_short() {
    let out = std_doc(&["std::list"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(
        out.stdout
            .starts_with("std::list\n\n  Functions for the built-in `List<T>`"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains(
            "\npub fn length<T>(xs: List<T>) -> Int\n    Returns the number of elements in `xs` (D-301).\n\n"
        ),
        "{}",
        out.stdout
    );
    // The builtin type that is homed in the module is listed last, without
    // the module's doc comment a second time.
    assert!(out.stdout.ends_with("\n\ntype List<T>\n"), "{}", out.stdout);
    let modules = std_doc(&["std"]);
    assert!(
        modules
            .stdout
            .contains("std::list\n    Functions for the built-in `List<T>`")
    );
    assert!(modules.stdout.contains("\nstd::option\n"));
    assert!(
        modules
            .stdout
            .lines()
            .filter(|line| line.starts_with("std::"))
            .count()
            > 50
    );
}

/// A prelude name, another language's name for a std function, a name
/// that several modules have, a part of a name, and a name nothing has.
#[test]
fn names_are_searched() {
    let option = std_doc(&["Option"]);
    assert!(
        option.stdout.starts_with(
            "std::option::Option\n\npub exposed type Option<T> {\n  Some(T),\n  None,\n}\n"
        ),
        "{}",
        option.stdout
    );
    let alias = std_doc(&["list::reduce"]);
    assert!(
        alias.stdout.starts_with(
            "std has no `list::reduce`; Cheby's name for it is `list::fold`\n\nstd::list::fold\n\npub fn fold<T, A>("
        ),
        "{}",
        alias.stdout
    );
    let several = std_doc(&["parse"]);
    assert!(
        several.stdout.contains(
            "std::int::parse\n    pub fn parse(text: String) -> Result<Int, Nil>\n        "
        ),
        "{}",
        several.stdout
    );
    assert!(several.stdout.contains("std::float::parse\n"));
    let part = std_doc(&["starts_wi"]);
    assert!(
        part.stdout.contains("std::string::starts_with\n"),
        "{}",
        part.stdout
    );
    let nothing = std_doc(&["no_such_thing_at_all"]);
    assert_eq!(nothing.status, Some(1));
    assert_eq!(nothing.stdout, "");
    assert_eq!(
        nothing.stderr,
        "error: nothing is named `no_such_thing_at_all`\n\
         help: `cheby doc std` lists the modules of the standard library\n"
    );
}

/// A module of the package shows every item, its private ones included.
#[test]
fn the_package_shows_all_its_items() {
    let packages = Packages::new();
    let out = packages.doc("app", &["app::util"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(
        out.stdout,
        "app::util

  Small helpers.

fn twice(n: Int) -> Int
    Twice `n`.

priv fn doubled(n: Int) -> Int
"
    );
    let by_name = packages.doc("app", &["twice"]);
    assert_eq!(
        by_name.stdout,
        "app::util::twice\n\nfn twice(n: Int) -> Int\n\n  Twice `n`.\n"
    );
}

/// A dependency is named by its key in the manifest, and shows what the
/// package may name: `pub` items, an opaque type without its variants and
/// an exposed one with its fields. Inside the library itself, every item
/// shows.
#[test]
fn a_dependency_shows_what_the_package_may_name() {
    let packages = Packages::new();
    let out = packages.doc("app", &["geo"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "geo

  Shapes and their areas.

pub type Shape
    A shape.

pub exposed type Point {
  x: Int,
  y: Int,
}
    A point, with its fields in view.

pub fn square(side: Int) -> Shape
    Makes a square with sides of `side`.

pub fn area(shape: Shape) -> Int
    The area of `shape`.
"
    );
    let item = packages.doc("app", &["geo::area"]);
    assert_eq!(
        item.stdout,
        "geo::area\n\npub fn area(shape: Shape) -> Int\n\n  The area of `shape`. Circles are rounded down.\n"
    );
    let hidden = packages.doc("app", &["geo::scaled"]);
    assert_eq!(hidden.status, Some(1), "{}", hidden.stdout);
    let inside = packages.doc("geometry", &["scaled"]);
    assert_eq!(
        inside.stdout,
        "geometry::scaled\n\nfn scaled(radius: Int) -> Int\n"
    );
}

/// `--format json` gives a line for a module and one for each item, with
/// the whole doc comment.
// @decisions: D-1947
#[test]
fn json_lines() {
    let packages = Packages::new();
    let out = packages.doc("app", &["geo", "--format", "json"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let lines: Vec<Value> = out
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 5, "{}", out.stdout);
    assert_eq!(lines[0]["type"], "module");
    assert_eq!(lines[0]["path"], "geo");
    assert_eq!(lines[0]["origin"], "dependency");
    assert_eq!(lines[0]["doc"], "Shapes and their areas.");
    let area = &lines[4];
    assert_eq!(area["type"], "item");
    assert_eq!(area["module"], "geo");
    assert_eq!(area["name"], "area");
    assert_eq!(area["kind"], "fn");
    assert_eq!(area["signature"], "pub fn area(shape: Shape) -> Int");
    assert_eq!(
        area["doc"],
        "The area of `shape`. Circles are rounded down."
    );
    assert_eq!(area["targets"], serde_json::json!(["native", "js"]));
    assert!(area.get("deprecated").is_none());
    assert_eq!(lines[1]["kind"], "type");
}

/// A package that cannot be read costs a note, and std still answers.
/// Without a path there is nothing to fall back to, so its error is shown.
#[test]
fn an_unreadable_package_leaves_std() {
    let dir = FreshDir::create("cli-doc-broken").unwrap();
    let cache = FreshDir::create("cli-doc-cache").unwrap();
    std::fs::write(dir.path().join("cheby.toml"), "name = \n").unwrap();
    let out = doc_in(dir.path(), cache.path(), &["list::length"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(
        out.stderr.starts_with(
            "note: the package was not read, so only the standard library is searched: "
        ),
        "{}",
        out.stderr
    );
    assert!(out.stdout.starts_with("std::list::length\n"));
    let html = doc_in(dir.path(), cache.path(), &[]);
    assert_eq!(html.status, Some(1));
    assert!(html.stderr.starts_with("error[E0036]: "), "{}", html.stderr);
    assert!(!dir.path().join("build").exists());
}

/// Without a path, `cheby doc` writes the package's pages to `build/doc`,
/// with its `pub` items only, a program's too (D-2440).
// @decisions: D-2440
#[test]
fn pages_of_a_package() {
    let packages = Packages::new();
    let out = packages.doc("geometry", &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        ("build/doc/index.html\n", "")
    );
    let pages = packages.dir.path().join("geometry/build/doc");
    let index = std::fs::read_to_string(pages.join("index.html")).unwrap();
    for shown in [
        "id=\"Shape\"",
        "id=\"Point\"",
        "id=\"square\"",
        "id=\"area\"",
    ] {
        assert!(index.contains(shown), "{shown}: {index}");
    }
    // Neither the package's helper nor the variants of an opaque type.
    for hidden in ["scaled", "Circle("] {
        assert!(!index.contains(hidden), "{hidden}: {index}");
    }
    // The same package gives the same bytes.
    let again = packages.doc("geometry", &["-o", "other"]);
    assert_eq!(again.stdout, "other/index.html\n");
    for name in ["index.html", "cheby-doc.css", "cheby-doc.js"] {
        let other = packages.dir.path().join("geometry/other").join(name);
        assert_eq!(
            std::fs::read(pages.join(name)).unwrap(),
            std::fs::read(other).unwrap(),
            "{name}"
        );
    }

    let out = packages.doc("app", &["--format=json"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "{\"type\":\"doc\",\"path\":\"build/doc/index.html\"}\n"
    );
    let app = packages.dir.path().join("app/build/doc");
    let index = std::fs::read_to_string(app.join("index.html")).unwrap();
    assert!(
        index.contains("This package has no <code>pub</code> items."),
        "{index}"
    );
    assert!(!app.join("app.util.html").exists());
}

/// `[doc] output` names the directory of the pages, from any directory of
/// the package, and a file there that `cheby doc` did not write stays
/// (D-2441).
// @decisions: D-2441
#[test]
fn pages_go_where_the_manifest_says() {
    let packages = Packages::new();
    let root = packages.dir.path().join("geometry");
    let manifest = root.join("cheby.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}\n[doc]\noutput = \"docs\"\n")).unwrap();
    let out = doc_in(&root.join("src"), packages.cache.path(), &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(root.join("docs/index.html").is_file());
    assert!(!root.join("build/doc").exists());

    std::fs::write(root.join("docs/index.html"), "<p>mine</p>\n").unwrap();
    let out = packages.doc("geometry", &[]);
    assert_eq!((out.stdout.as_str(), out.status), ("", Some(1)));
    assert_eq!(
        out.stderr,
        "error: `docs/index.html` is in the way: `cheby doc` did not write it\n\
         help: move it, or give another directory with `-o` or with `output` in `[doc]`\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("docs/index.html")).unwrap(),
        "<p>mine</p>\n"
    );
}

/// A package with an error gets its diagnostics and no page.
#[test]
fn no_pages_for_a_package_with_an_error() {
    let packages = Packages::new();
    let main = packages.dir.path().join("geometry/src/main.cheby");
    std::fs::write(&main, GEOMETRY.replace("side * side", "side == side")).unwrap();
    let out = packages.doc("geometry", &[]);
    assert_eq!((out.stdout.as_str(), out.status), ("", Some(1)));
    assert!(out.stderr.starts_with("error[E0047]: "), "{}", out.stderr);
    assert!(!packages.dir.path().join("geometry/build/doc").exists());
}
