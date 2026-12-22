//! The release inliner across units (design T8, T9): a body of another
//! module of the package, with its closures and static dictionaries, and
//! std's bodies by name ([`crate::export::PortableBody`]); what never
//! crosses (a `priv` helper, a wait that keeps its caller's frame,
//! D-861); the user's call as the location of a copied std body that keeps
//! its caller's frame (D-2099); positions and shared functions of the
//! copies.

use std::cell::RefCell;
use std::rc::Rc;

use cheby_iface::DefId;

use crate::dump_function;
use crate::export::{Exported, PLACEHOLDER_SPAN, PortableBodies, PortableBody};
use crate::golden_tests::check_golden;
use crate::inline::locates_at_call;
use crate::ir::{
    Abi, Const, FnKey, Function, MirModule, Operand, StaticKind, Terminator, UnitKind,
};
use crate::repr::Repr;
use crate::test_support::{lower_source, lower_source_release, with_release_defs};

/// `app::util`: a closure that captures, a static dictionary, a function
/// value, and a public function whose body calls a `priv` helper.
const UTIL: &str = "//! Helpers that other modules inline.

import std::int
import std::list

/// Each element times `k`, through a closure that captures `k`.
fn scale(xs: List<Int>, k: Int) -> List<Int> {
  list::map(xs, fn(x) { x * k })
}

/// The list in order, through `Compare`'s static dictionary of `Int`.
fn sorted(xs: List<Int>) -> List<Int> {
  list::sort(xs)
}

/// Each element as text, through a function value.
fn texts(xs: List<Int>) -> List<String> {
  list::map(xs, int::show)
}

/// `n` counted down to 0, through a `priv` helper that stays a call.
pub fn wrap(n: Int) -> Int {
  helper(n)
}

priv fn helper(n: Int) -> Int {
  case n {
    0 => 0
    _ => helper(n - 1)
  }
}
";

const MAIN: &str = "//! Calls the helpers of `app::util`.

import std::io

import app::util

fn main() {
  let xs = util::scale([3, 1, 2], 10)
  let ys = util::sorted(xs)
  let zs = util::texts(ys)
  let w = util::wrap(41)
  io::println(\"{zs} {w}\")
}
";

/// The item named `item` of `unit`.
fn named<'u>(unit: &'u MirModule, item: &str) -> &'u Function {
    unit.functions
        .iter()
        .find(|f| matches!(f.key, FnKey::Item(d) if unit.name(d).is_ok_and(|n| &*n.item == item)))
        .unwrap_or_else(|| panic!("no {item}"))
}

/// D-918: a body of another module comes with its closures, renumbered
/// as closures of the host, and with the static dictionary and the value
/// shim it names; a body that calls a `priv` helper of its module stays
/// a call. The counted program is valid.
#[test]
fn bodies_of_another_module_come_with_their_closures_and_statics() {
    let lowered = lower_source_release(&[("", MAIN), ("util", UTIL)], false);
    let unit = lowered.unit("app");
    let main = named(unit, "main");
    let text = dump_function(unit, main).unwrap();
    for gone in ["app::util::scale", "app::util::sorted", "app::util::texts"] {
        assert!(!text.contains(gone), "{gone} was not inlined:\n{text}");
    }
    assert!(text.contains("call app::util::wrap("), "{text}");
    let main_def = if let FnKey::Item(d) = main.key {
        Some(d)
    } else {
        None
    }
    .unwrap();
    let closures: Vec<&Function> = unit
        .functions
        .iter()
        .filter(|f| matches!(f.key, FnKey::Closure { owner, .. } if owner == main_def))
        .collect();
    // `scale`'s closure and `list::map`'s, `list::sort`'s and `texts`'s
    // `list::map`'s, each its own.
    assert_eq!(closures.len(), 4, "{}", lowered.dump());
    let mut keys: Vec<FnKey> = closures.iter().map(|f| f.key).collect();
    keys.dedup();
    assert_eq!(keys.len(), 4, "{keys:?}");
    let dict = unit
        .statics
        .iter()
        .find(|s| s.kind == StaticKind::Dict && &*s.module == "app::util");
    assert!(dict.is_some(), "{:?}", unit.statics);
    // The copied value shim is the one its own module's unit defines.
    let util = lowered.unit("app::util");
    let shim_of = |u: &MirModule| {
        u.functions
            .iter()
            .find(|f| {
                matches!(f.key, FnKey::ValueShim(d) if u.name(d).is_ok_and(|n| n.path() == "std::int::show"))
            })
            .map(|f| dump_function(u, f).unwrap())
    };
    assert_eq!(shim_of(unit), shim_of(util));
    assert!(shim_of(unit).is_some());
    let counted = lower_source_release(&[("", MAIN), ("util", UTIL)], true);
    assert!(
        counted
            .function("app", "app::main")
            .contains("call_foreign")
    );
}

/// D-2019, refining D-1234: a copied closure keeps the name of the function it was
/// written in, though its key is the host's: `scale`'s own closure is
/// `app::util::scale`'s, and `list::map`'s, which `util`'s unit copied
/// first, stays `std::list::map`'s through the second copy. A closure of
/// the host's own is named by its key.
#[test]
fn a_copied_closure_keeps_the_name_of_its_function() {
    let lowered = lower_source_release(&[("", MAIN), ("util", UTIL)], false);
    let unit = lowered.unit("app");
    let mut names: Vec<String> = unit
        .functions
        .iter()
        .filter(|f| matches!(f.key, FnKey::Closure { .. }))
        .map(|f| {
            let (owner, index) = f.copied_from.unwrap_or_else(|| panic!("{:?}", f.key));
            format!("{}::{{fn#{index}}}", unit.name(owner).unwrap().path())
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "app::util::scale::{fn#0}",
            "std::list::map::{fn#0}",
            "std::list::map::{fn#0}",
            "std::list::sort::{fn#0}",
        ],
        "{}",
        lowered.dump()
    );
    // `util`'s own closure of `scale` is named by its key.
    let util = lowered.unit("app::util");
    let own = util
        .functions
        .iter()
        .filter(|f| matches!(f.key, FnKey::Closure { .. }) && f.copied_from.is_none())
        .count();
    assert!(own > 0, "{}", lowered.dump());
}

/// A program that reaches `list::map` and `list::sort`, importing
/// `before` first, so that `std::list`'s module id depends on it.
fn list_user(before: &str) -> String {
    format!(
        "//! Maps and sorts a list.

{before}import std::io
import std::list

fn main() {{
  let xs = list::sort(list::map([3, 1, 2], fn(x) {{ x * 2 }}))
  io::println(\"{{xs}}\")
}}
"
    )
}

/// The def of the function `path` names in one of `units`.
fn item_def(units: &[MirModule], path: &str) -> DefId {
    units
        .iter()
        .find_map(|u| {
            u.functions.iter().find_map(|f| {
                let FnKey::Item(d) = f.key else {
                    return None;
                };
                u.name(d).is_ok_and(|n| n.path() == path).then_some(d)
            })
        })
        .unwrap_or_else(|| panic!("no {path}"))
}

/// What a probe of [`with_release_defs`] hands back to its test.
type Slot<T> = Rc<RefCell<Option<T>>>;

/// A function of `key` that returns `Nil`.
fn returning_nil(key: FnKey) -> Function {
    let mut b =
        crate::builder::FunctionBuilder::new(key, Abi::Cheby, Repr::Value, PLACEHOLDER_SPAN)
            .unwrap();
    b.terminate(Terminator::Return(Operand::Const(Const::Nil)))
        .unwrap();
    b.finish().unwrap()
}

/// D-2019, refining D-1234: a copied closure's name crosses front ends. A
/// portable body of `std::list::map` whose closure was copied from
/// `std::list::sort`, a def only `copied_from` names, names that def
/// ([`PortableBody::of`]), keeps it through its bytes, and the build of
/// another front end, where `std::list` has another module id, reads it
/// as its own def of `std::list::sort` ([`PortableBody::import`]).
#[test]
fn a_copied_closure_keeps_its_name_across_front_ends() {
    let bytes: Slot<(Vec<u8>, DefId)> = Rc::default();
    let written = Rc::clone(&bytes);
    with_release_defs(&[("", &list_user(""))], move |units, defs| {
        let map = item_def(units, "std::list::map");
        let sort = item_def(units, "std::list::sort");
        let mut closure = returning_nil(FnKey::Closure {
            owner: map,
            index: 0,
        });
        closure.copied_from = Some((sort, 2));
        let body = Exported {
            def: map,
            function: returning_nil(FnKey::Item(map)),
            closures: vec![closure],
            shared: Vec::new(),
            statics: Vec::new(),
            source: None,
            inline: true,
            helpers: Vec::new(),
        };
        let portable = PortableBody::of(body, defs).unwrap();
        assert_eq!(portable.name_of(sort), Some(("std::list", "sort")));
        let bodies: PortableBodies =
            std::iter::once(((Box::from("std::list"), Box::from("map")), portable)).collect();
        *written.borrow_mut() = Some((crate::export::encode_bodies(&bodies), sort));
    });
    let (encoded, theirs) = bytes.borrow_mut().take().unwrap();
    let read = Rc::new(RefCell::new(None));
    let seen = Rc::clone(&read);
    let other =
        list_user("import std::bytes\nimport std::float\nimport std::int\nimport std::string\n");
    with_release_defs(&[("", &other)], move |units, defs| {
        let map = item_def(units, "std::list::map");
        let sort = item_def(units, "std::list::sort");
        assert_ne!(
            sort, theirs,
            "std::list has the same module id in both builds"
        );
        let bodies = crate::export::decode_bodies(&encoded).unwrap();
        let portable = bodies.values().next().unwrap();
        let body = portable.import(defs).unwrap().unwrap();
        *seen.borrow_mut() = Some((body, map, sort));
    });
    let (body, map, sort) = read.borrow_mut().take().unwrap();
    assert_eq!(body.def, map);
    let closure = body.closures.first().unwrap();
    assert_eq!(
        closure.key,
        FnKey::Closure {
            owner: map,
            index: 0
        }
    );
    assert_eq!(closure.copied_from, Some((sort, 2)));
    assert_eq!(body.function.copied_from, None);
}

/// D-1172: a body from another file takes the call's position, so the
/// host's line table holds no position the debug build's does not.
// @decisions: D-1172
#[test]
fn a_body_from_another_file_takes_the_calls_position() {
    let debug = lower_source(&[("", MAIN), ("util", UTIL)]);
    let release = lower_source_release(&[("", MAIN), ("util", UTIL)], false);
    let before = &named(debug.unit("app"), "main").positions.table;
    let unit = release.unit("app");
    let after = &named(unit, "main").positions.table;
    assert_ne!(after.as_slice(), []);
    assert!(
        after.iter().all(|p| before.contains(p)),
        "{after:?} {before:?}"
    );
    for f in &unit.functions {
        if matches!(f.key, FnKey::Closure { .. }) {
            assert!(
                f.positions.table.iter().all(|p| before.contains(p)),
                "{f:?}"
            );
        }
    }
}

/// Std's `int::compare` crosses by name into user code, and the clean-up
/// threads its `Order` to the arm, with no tag read and no call left.
#[test]
fn int_compare_inlines_into_user_code() {
    let source = "//! Describes how two numbers compare.

import std::int
import std::io

fn describe(a: Int, b: Int) -> String {
  case int::compare(a, b) {
    Less => \"less\"
    Equal => \"equal\"
    Greater => \"greater\"
  }
}

fn main() {
  io::println(describe(1, 2))
}
";
    let lowered = lower_source_release(&[("", source)], false);
    let describe = lowered.function("app", "app::describe");
    check_golden("inline/int_compare_across", &describe);
    assert!(!describe.contains("std::int::compare"), "{describe}");
    assert!(!describe.contains("read_tag"), "{describe}");
    let counted = lower_source_release(&[("", source)], true);
    assert!(!counted.function("app", "app::describe").contains("call "));
}

/// D-861, D-1770: a std wait that keeps its caller's frame is never
/// inlined, so a deadlock report still names the caller's call; the other
/// std functions that keep it may be (D-2099).
#[test]
fn a_frame_keeping_wait_is_never_inlined() {
    let source = "//! Sleeps once.

import std::duration
import std::io
import std::time

fn main() {
  time::sleep(duration::milliseconds(1))
  io::println(\"done\")
}
";
    assert!(crate::waits::keeps_frame("std::time", "sleep"));
    let lowered = lower_source_release(&[("", source)], false);
    let main = lowered.function("app", "app::main");
    assert!(main.contains("std::time::sleep("), "{main}");
}

/// D-2099: a std function that keeps its caller's frame but is no wait,
/// such as `channel::receive_now`, is inlined into user code, and every
/// call copied from its body takes the user's call as its location, so the
/// walk from its kernel's wrapper finds the user's line. Std's own code
/// still records no call location: a body copied into a std host keeps
/// its own (D-856), and std has none.
#[test]
fn a_frame_keeping_std_function_inlined_into_user_code_takes_the_users_call() {
    let source = "//! Polls a channel through a helper.

import std::channel

fn poll(rx: channel::Receiver<Int>) -> Option<Result<Int, Nil>> {
  channel::receive_now(rx)
}

fn main() {
  let (_tx, rx) = channel::new::<Int>(1)
  let _ = poll(rx)
}
";
    assert!(crate::waits::keeps_frame("std::channel", "receive_now"));
    assert!(!crate::waits::is_wait("std::channel", "receive_now"));
    let lowered = lower_source_release(&[("", source)], false);
    let app = lowered.unit("app");
    let poll = named(app, "poll");
    let text = dump_function(app, poll).unwrap();
    assert!(!text.contains("std::channel::receive_now("), "{text}");
    assert!(text.contains("sys_receive_now("), "{text}");
    let locs: Vec<&str> = poll
        .call_locs
        .iter()
        .map(|&(_, s)| &**poll.call_loc_strings.get(s).unwrap())
        .collect();
    assert!(!locs.is_empty(), "{text}");
    assert!(locs.iter().all(|l| l.ends_with(":6:3")), "{locs:?}");
    for unit in &lowered.units {
        if unit.path.starts_with("std") {
            assert!(
                unit.functions.iter().all(|f| f.call_locs.is_empty()),
                "{} records a call location",
                unit.path
            );
        }
    }
}

/// D-2099, D-870: which copies take the inlined call's location. A std
/// export copied into a user code unit or into a tests unit, std's
/// included, does; one copied into a std code unit does not, nor does a
/// user export. Std's code units record no call location today, so the
/// choice moves no build yet: this pins it for the day they do.
// @decisions: D-870
#[test]
fn only_a_std_body_copied_out_of_std_code_takes_the_calls_location() {
    let seen: Slot<[bool; 4]> = Rc::default();
    let written = Rc::clone(&seen);
    let source = "//! Polls a channel through a helper.

import std::channel

fn poll(rx: channel::Receiver<Int>) -> Option<Result<Int, Nil>> {
  channel::receive_now(rx)
}

fn main() {
  let (_tx, rx) = channel::new::<Int>(1)
  let _ = poll(rx)
}
";
    with_release_defs(&[("", source)], move |units, defs| {
        let export = |def: DefId| Exported {
            def,
            function: returning_nil(FnKey::Item(def)),
            closures: Vec::new(),
            shared: Vec::new(),
            statics: Vec::new(),
            source: None,
            inline: true,
            helpers: Vec::new(),
        };
        let unit = |path: &str| {
            units
                .iter()
                .find(|u| &*u.path == path && matches!(u.unit, UnitKind::Code(_)))
                .unwrap_or_else(|| panic!("no unit {path}"))
        };
        let std_export = export(item_def(units, "std::channel::receive_now"));
        let user_export = export(item_def(units, "app::poll"));
        let app = unit("app");
        let std_code = unit("std::channel");
        let mut std_tests = std_code.clone();
        let UnitKind::Code(module) = std_code.unit else {
            panic!("std::channel is no code unit")
        };
        std_tests.unit = UnitKind::Tests(module);
        *written.borrow_mut() = Some([
            locates_at_call(app, &std_export, defs),
            locates_at_call(std_code, &std_export, defs),
            locates_at_call(&std_tests, &std_export, defs),
            locates_at_call(app, &user_export, defs),
        ]);
    });
    let seen = seen.borrow_mut().take().unwrap();
    assert_eq!(seen, [true, false, true, false]);
}

/// D-264: inlining across units gives the same units twice.
// @decisions: D-264
#[test]
fn inlining_across_units_is_deterministic() {
    let files = [("", MAIN), ("util", UTIL)];
    assert_eq!(
        lower_source_release(&files, true).dump(),
        lower_source_release(&files, true).dump()
    );
}
