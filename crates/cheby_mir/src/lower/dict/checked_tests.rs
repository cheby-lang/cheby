//! Lowering tests for the function packages of interfaces with contracts
//! (§8.5.1, D-2861, D-2863, D-2864, D-2903), through `test_support::lower_source`.
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use crate::ir::{Callee, Const, FnKey, LayoutRef, MirModule, Rvalue, StaticKind, StaticObject};
use crate::test_support::lower_source;

const MAIN: &str = r#"
import std::io

interface Size {
  fn size(value: Self, scale: Int) -> Int
    requires scale > 0
    ensures n => n >= 0

  fn name(value: Self) -> String
}

type Count {
  Count(Int)
}

fn size(value: Count, scale: Int) -> Int {
  let Count(n) = value
  n * scale
}

fn name(_value: Count) -> String {
  "count"
}

fn measure<T: Size>(value: T) -> Int {
  let n = Size::size(value, 2)
  n + 1
}

fn main() {
  let d: dyn Size = Count(3)
  let m = measure(Count(2))
  let s = Size::size(d, 1)
  io::println("{m} {s}")
}
"#;

/// The static named `name` of kind `kind`.
fn static_named<'u>(unit: &'u MirModule, kind: StaticKind, name: &str) -> &'u StaticObject {
    unit.statics
        .iter()
        .find(|s| s.kind == kind && &*s.name == name)
        .unwrap_or_else(|| panic!("no static `{name}`"))
}

/// The static that the constant `c` names.
fn target<'u>(unit: &'u MirModule, c: &Const) -> &'u StaticObject {
    let Const::Static(id) = c else {
        panic!("{c:?} is not a static");
    };
    unit.static_object(*id).unwrap()
}

// @decisions: D-2863
/// The package of an interface with contracts is a checked package whose
/// function with a check is a closure of its entry over the unchecked
/// package, `<name>$raw`, and whose entries of tail calls follow the
/// functions; a function without a check is the type's function in both.
/// The unchecked package's entry of tail calls is the function.
#[test]
fn packages_with_contracts_hold_entries_over_unchecked_packages() {
    let l = lower_source(&[("", MAIN)]);
    let unit = l.unit("app");
    let checked = static_named(unit, StaticKind::Dict, "app::Size$app::Count");
    let raw = static_named(unit, StaticKind::Dict, "app::Size$app::Count$raw");
    let layout = LayoutRef::Dict {
        fns: 3,
        embedded: 0,
    };
    assert_eq!(checked.layout, layout);
    assert_eq!(raw.layout, layout);
    assert_eq!(
        raw.fields[1],
        Const::FnValue(unit_def(unit, "Count", "size"))
    );
    assert_eq!(raw.fields[3], raw.fields[1], "the unchecked tail entry");
    assert_eq!(checked.fields[2], raw.fields[2], "`name` has no check");
    let size = unit_def(unit, "Size", "size");
    for (field, tail) in [(1, false), (3, true)] {
        let entry = target(unit, &checked.fields[field]);
        assert_eq!(entry.layout, LayoutRef::Closure(1));
        assert_eq!(
            entry.fields[0],
            Const::Code(FnKey::IfaceEntry {
                iface_fn: size,
                tail,
                omit: false,
            })
        );
        assert_eq!(target(unit, &entry.fields[1]).name, raw.name);
    }
}

/// What the entry of the interface function `iface_fn` calls, in order: a
/// function by its name, and the type's function as `function`, or `tail
/// call` in tail position.
fn entry_calls(unit: &MirModule, iface_fn: cheby_iface::DefId, tail: bool) -> Vec<String> {
    let key = FnKey::IfaceEntry {
        iface_fn,
        tail,
        omit: false,
    };
    let f = unit
        .function(key)
        .unwrap_or_else(|| panic!("no entry {key:?}"));
    let mut out = Vec::new();
    for b in &f.blocks {
        for s in &b.stmts {
            if let crate::ir::Stmt::Assign {
                value: Rvalue::Call { callee, .. },
                ..
            } = s
            {
                out.push(match callee {
                    Callee::Direct(def) => {
                        let name = unit.names.iter().find(|n| n.def == *def).unwrap();
                        name.item.to_string()
                    }
                    Callee::Indirect(_) => "function".to_owned(),
                    other => format!("{other:?}"),
                });
            }
        }
        if let crate::ir::Terminator::TailCall { .. } = b.term {
            out.push("tail call".to_owned());
        }
    }
    out
}

// @decisions: D-2552, D-2861, D-2863
/// The entry calls the `requires` check, the type's function, then the
/// `ensures` check, and returns the result; the entry of tail calls
/// calls the `requires` check and tail-calls the function.
#[test]
fn entries_call_the_checks_around_the_function() {
    let l = lower_source(&[("", MAIN)]);
    let unit = l.unit("app");
    let size = unit_def(unit, "Size", "size");
    assert_eq!(
        entry_calls(unit, size, false),
        ["Size$size$requires", "function", "Size$size$ensures"]
    );
    assert_eq!(
        entry_calls(unit, size, true),
        ["Size$size$requires", "tail call"]
    );
}

// @decisions: D-2552, D-2903
/// The entry wraps the arguments after the `requires` check and the result
/// before the `ensures` check, and the entry of tail calls wraps only the
/// arguments. A function that only wraps its result has an entry of tail
/// calls too, and a parameter whose type holds a refined alias outside its
/// function type wraps nothing.
#[test]
fn entries_wrap_the_function_values_of_the_signature() {
    let source = "type Port = Int where p => p > 0

type Handler = fn(Port) -> Int

interface Serve {
  fn serve(value: Self, first: Int, handler: Handler, rest: List<fn(Port) -> Int>) -> Handler
    requires first > 0
    ensures made => made(first) > 0

  fn plain(value: Self, pair: (Port, fn(Int) -> Int)) -> fn(Port) -> Int
}

type Count {
  Count(Int)
}

fn serve(_value: Count, _first: Int, handler: fn(Int) -> Int, _rest: List<fn(Int) -> Int>) -> fn(Int) -> Int {
  handler
}

fn plain(_value: Count, pair: (Int, fn(Int) -> Int)) -> fn(Int) -> Int {
  let (_, f) = pair
  f
}

fn main() {
  let d: dyn Serve = Count(3)
  let _ = Serve::serve(d, 1, fn(n) { n }, [])
}
";
    let l = lower_source(&[("", source)]);
    let unit = l.unit("app");
    let serve = unit_def(unit, "Serve", "serve");
    assert_eq!(
        entry_calls(unit, serve, false),
        [
            "Serve$serve$requires",
            "Serve$serve$wrap2",
            "Serve$serve$wrap3",
            "function",
            "Serve$serve$wrap_result",
            "Serve$serve$ensures",
        ]
    );
    assert_eq!(
        entry_calls(unit, serve, true),
        [
            "Serve$serve$requires",
            "Serve$serve$wrap2",
            "Serve$serve$wrap3",
            "tail call",
        ]
    );
    let plain = unit_def(unit, "Serve", "plain");
    assert_eq!(
        entry_calls(unit, plain, false),
        [
            "Serve$plain$requires",
            "function",
            "Serve$plain$wrap_result",
        ]
    );
    assert_eq!(
        entry_calls(unit, plain, true),
        ["Serve$plain$requires", "tail call"]
    );
}

/// The def of `owner::item` among the unit's names, an item of module
/// `app` written `owner` then `item`, as `Size::size` or `size` of
/// `Count`'s module.
fn unit_def(unit: &MirModule, owner: &str, item: &str) -> cheby_iface::DefId {
    let full = if owner == "Count" {
        item.to_owned()
    } else {
        format!("{owner}::{item}")
    };
    unit.names
        .iter()
        .find(|n| *n.item == *full && &*n.module == "app")
        .unwrap_or_else(|| panic!("no def `{full}`"))
        .def
}
