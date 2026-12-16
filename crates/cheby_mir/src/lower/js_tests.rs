//! Lowering for `js`: std's kernels called at the call site, a package's
//! externals through their wrappers, and nothing of the native runtime's
//! addresses.

use crate::golden_tests::check_golden;
use crate::ir::{LayoutRef, Rvalue, Stmt};
use crate::test_support::lower_source_js;

const STD: &str = "import std::int
import std::io
import std::list
import std::map
import std::string

fn bump(found: Option<Int>) -> Int {
  case found {
    Some(n) => n + 1
    None => 1
  }
}

fn count(counts: map::Map<String, Int>, word: String) -> map::Map<String, Int> {
  map::upsert(counts, word, bump)
}

fn known(counts: map::Map<String, Int>, word: String) -> Int {
  case map::get(counts, word) {
    Some(n) => n
    None => 0
  }
}

fn sizes(text: String) -> Int {
  list::fold(string::split(text, \",\"), 0, fn(total, part) { total + string::length(part) })
}

fn grown(xs: List<Int>, n: Int) -> List<Int> {
  list::push(list::set(xs, 0, int::wrapping_add(n, 1)), n)
}

fn sorted(xs: List<Int>) -> List<Int> {
  list::sort_with(xs, fn(a, b) { int::compare(b, a) })
}

fn main() -> Result<Nil, String> {
  let counts = count(map::new(), \"a\")
  let push = list::push::<Int>
  let n = known(counts, \"a\")
  let total = sizes(\"a,b\")
  let xs = sorted(push(grown([1], 2), 3))
  io::println(\"{n} {total} {xs:?}\")
  Ok(Nil)
}
";

const PACKAGE: &str = "/// A node of the page.
@external(js, \"./dom.mjs\", \"release\")
type Node

@external(js, \"./dom.mjs\", \"node\")
@external(native, \"app_node\")
fn node(name: String, scale: Float) -> Node

@external(js, \"./dom.mjs\", \"listen\")
@external(native, \"app_listen\")
fn listen(node: Node, handler: fn(Node, Float, String) -> Nil)

@external(js, \"./dom.mjs\", \"load\")
@external(native, \"app_load\")
@async
fn load(node: Node) -> Float

/// Native runs its C function, `js` the body.
@external(native, \"app_area\")
fn area(x: Float, y: Float) -> Float {
  times(x, y)
}

/// `js` runs its function, native the body.
@external(js, \"./area.mjs\", \"times\")
fn times(x: Float, y: Float) -> Float {
  x * y
}

fn main() {
  let n = node(\"a\", 2.0)
  listen(n, fn(_, _, _) { Nil })
  let _ = area(load(n), 1.0)
}
";

/// Std's kernels are called at the call site, a list's push and set are
/// the list helpers, an instruction stays one, and the function given to
/// `upsert` and `sort_with` goes to the kernel.
#[test]
fn std_kernels_are_called_at_the_call_site() {
    let lowered = lower_source_js(&[("", STD)], false);
    let unit = lowered.unit("app");
    let text = crate::dump(unit).unwrap();
    check_golden("js/std", &text);
    let all = lowered.dump();
    for native in [
        "call_foreign",
        "effect_check",
        "loop_check",
        "map_find",
        "split_next",
        "map_upsert",
        "trampoline",
        "const_init",
        "drop_reuse",
    ] {
        assert!(!all.contains(native), "{native} in:\n{all}");
    }
}

/// A package's external is called through its wrapper, whose call says how
/// each value crosses.
#[test]
fn a_packages_externals_go_through_wrappers() {
    let lowered = lower_source_js(&[("", PACKAGE)], false);
    let text = crate::dump(lowered.unit("app")).unwrap();
    check_golden("js/package", &text);
    assert!(!text.contains("call_foreign"), "{text}");
}

/// A release build copies the code of a closure to where it is called. On
/// `js` nothing reads the captures of a closure from outside it, so there
/// each capture is what the closure was made of. `main` is left without its
/// closure, as on native. `kept` gives its closure away, and the closure
/// stays used at each such read, since its release releases the node
/// (D-205).
#[test]
fn copied_code_reads_no_capture_of_a_closure() {
    const SOURCE: &str = "import std::io

@external(js, \"./dom.mjs\", \"release\")
type Node

@external(js, \"./dom.mjs\", \"node\")
@external(native, \"app_node\")
fn node(name: String) -> Node

@external(js, \"./dom.mjs\", \"show\")
@external(native, \"app_show\")
fn show(node: Node, count: Int)

fn twice(f: fn(Int) -> Nil) {
  f(1)
  f(2)
}

fn kept(page: Node) -> fn(Int) -> Nil {
  let times = fn(n) { show(page, n) }
  times(4)
  times
}

fn main() {
  let page = node(\"a\")
  let name = \"b\"
  let times = fn(n) { show(page, n) }
  twice(times)
  io::println(name)
  times(3)
  let again = kept(page)
  again(5)
}
";
    let lowered = lower_source_js(&[("", SOURCE)], true);
    let text = lowered.dump();
    for f in lowered.units.iter().flat_map(|unit| &unit.functions) {
        for s in f.blocks.iter().flat_map(|b| &b.stmts) {
            if let Stmt::Assign {
                value:
                    Rvalue::Field {
                        base,
                        layout: LayoutRef::Closure(_),
                        ..
                    },
                ..
            } = s
            {
                assert_eq!(f.params.first(), Some(base), "{:?} in:\n{text}", f.key);
            }
        }
    }
    check_golden("js/release", &crate::dump(lowered.unit("app")).unwrap());
}
