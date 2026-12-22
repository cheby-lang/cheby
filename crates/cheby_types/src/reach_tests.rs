//! The reach of contracts (§11.9): which functions can reach a foreign
//! function, the facts the interfaces publish, and E0089 (D-2534,
//! D-2557, D-2780 to D-2783).
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use cheby_iface::{ForeignTarget, ItemSig, Reach};

use crate::test_support::Build;
use crate::test_support::quiet::{build, build_with_std};

/// A small `std::list` whose kernels a constant may use.
const STD_LIST: &str = r#"//! Lists.

/// Whether `check` holds for every item.
@external(native, "cheby_list_all")
@external(js, "./list.mjs", "all")
pub fn all<T>(items: List<T>, check: fn(T) -> Bool) -> Bool
"#;

/// The fact of the function `name` of the module at `path`.
fn reach<'b>(b: &'b Build, path: &str, name: &str) -> Option<&'b Reach> {
    match b.fn_sig(path, name) {
        ItemSig::Fn(sig) => sig.reach.as_deref(),
        other => panic!("`{name}` is not a function: {other:?}"),
    }
}

fn target<'b>(b: &'b Build, path: &str, name: &str) -> Option<&'b ForeignTarget> {
    reach(b, path, name)
        .and_then(|r| r.foreign.as_ref())
        .map(|f| &f.target)
}

fn e0089(b: &Build) -> usize {
    b.codes().iter().filter(|c| *c == "E0089").count()
}

const AUDIT: &str = "//! Audit.\n\nimport std::io\n\n/// Prints and checks.\npub fn audit(n: Int) -> Bool {\n  io::println(\"checked\")\n  n > 0\n}\n";

#[test]
fn a_function_that_calls_a_foreign_function_publishes_it() {
    let b = build(&[
        ("audit", AUDIT),
        (
            "",
            "//! App.\n\nimport app::audit\n\nfn deep(n: Int) -> Bool {\n  audit::audit(n)\n}\n\nfn scale(n: Int) -> Int\n  requires deep(n)\n{\n  n\n}\n\nfn main() {\n  let _ = scale(1)\n}\n",
        ),
    ]);
    assert_eq!(
        target(&b, "app::audit", "audit"),
        Some(&ForeignTarget::Function("io::println".into()))
    );
    let deep = reach(&b, "app", "deep").unwrap();
    assert_eq!(
        deep.foreign.as_ref().and_then(|f| f.via.as_deref()),
        Some("app::audit::audit")
    );
    assert_eq!(e0089(&b), 1, "{}", b.rendered());
    assert!(
        b.rendered()
            .contains("`deep` reaches it through `app::audit::audit`"),
        "{}",
        b.rendered()
    );
}

#[test]
fn mutual_recursion_reaches_its_fixed_point() {
    let b = build(&[(
        "",
        "//! App.\n\nimport std::io\n\nfn ping(n: Int) -> Bool {\n  case {\n    n == 0 => pong(n)\n    _ => pong(n - 1)\n  }\n}\n\nfn pong(n: Int) -> Bool {\n  case {\n    n == 0 => {\n      io::println(\"done\")\n      True\n    }\n    _ => ping(n - 1)\n  }\n}\n\nfn even(n: Int) -> Bool {\n  case {\n    n == 0 => True\n    _ => odd(n - 1)\n  }\n}\n\nfn odd(n: Int) -> Bool {\n  case {\n    n == 0 => False\n    _ => even(n - 1)\n  }\n}\n\nfn f(n: Int) -> Int\n  requires ping(n)\n  requires even(n)\n{\n  n\n}\n\nfn main() {\n  let _ = f(2)\n}\n",
    )]);
    assert!(target(&b, "app", "ping").is_some());
    assert!(target(&b, "app", "pong").is_some());
    assert_eq!(reach(&b, "app", "even"), None);
    assert_eq!(reach(&b, "app", "odd"), None);
    assert_eq!(e0089(&b), 1, "{}", b.rendered());
}

#[test]
fn a_function_value_is_followed_where_it_is_known() {
    let b = build_with_std(
        &[("list", STD_LIST)],
        &[(
            "",
            "//! App.\n\nimport std::io\nimport std::list\n\nfn positive(n: Int) -> Bool {\n  n > 0\n}\n\nfn loud(n: Int) -> Bool {\n  io::println(\"checked\")\n  n > 0\n}\n\nfn apply(check: fn(Int) -> Bool, n: Int) -> Bool {\n  check(n)\n}\n\nfn f(items: List<Int>, check: fn(Int) -> Bool) -> Int\n  requires list::all(items, fn(item) { item > 0 })\n  requires list::all(items, positive)\n  requires apply(positive, 1)\n  requires apply(loud, 1)\n  requires list::all(items, check)\n{\n  0\n}\n\nfn main() {\n  let _ = f([1], positive)\n}\n",
        )],
    );
    // `apply` calls its first parameter and reaches nothing itself.
    let apply = reach(&b, "app", "apply").unwrap();
    assert!(apply.foreign.is_none());
    assert_eq!(&*apply.calls, &[0]);
    assert_eq!(reach(&b, "app", "positive"), None);
    // `apply(loud, 1)` and `list::all(items, check)`.
    assert_eq!(e0089(&b), 2, "{}", b.rendered());
}

#[test]
fn a_clause_may_call_through_a_bound_and_the_call_that_supplies_it_is_checked() {
    let b = build(&[
        (
            "named",
            "//! Named.\n\n/// Something with a name.\npub interface Named {\n  fn name(value: Self) -> String\n}\n",
        ),
        (
            "loud",
            "//! Loud.\n\nimport std::io\n\n/// Loud.\npub type Loud {\n  Loud(Int),\n}\n\n/// Its name, printed.\npub fn name(value: Loud) -> String {\n  io::println(\"named\")\n  \"loud\"\n}\n",
        ),
        (
            "quiet",
            "//! Quiet.\n\n/// Quiet.\npub type Quiet {\n  Quiet(Int),\n}\n\n/// Its name.\npub fn name(value: Quiet) -> String {\n  \"quiet\"\n}\n",
        ),
        (
            "",
            "//! App.\n\nimport app::loud\nimport app::named\nimport app::quiet\n\nfn has_name<T: named::Named>(value: T) -> Bool {\n  named::Named::name(value) != \"\"\n}\n\nfn f<T: named::Named>(value: T) -> Int\n  requires has_name(value)\n{\n  0\n}\n\nfn g<T: named::Named>(value: T) -> Int {\n  f(value)\n}\n\nfn main() {\n  let _ = f(quiet::Quiet(1))\n  let _ = g(quiet::Quiet(2))\n  let _ = f(loud::Loud(1))\n  let _ = g(loud::Loud(2))\n}\n",
        ),
    ]);
    let has_name = reach(&b, "app", "has_name").unwrap();
    assert!(has_name.foreign.is_none());
    assert_eq!(&*has_name.bounds, &[0]);
    assert_eq!(&*reach(&b, "app", "f").unwrap().checks, &[0]);
    assert_eq!(&*reach(&b, "app", "g").unwrap().checks, &[0]);
    // `f(loud::Loud(1))` and `g(loud::Loud(2))`.
    assert_eq!(e0089(&b), 2, "{}", b.rendered());
}

#[test]
fn builtin_operations_and_measures_reach_nothing() {
    let b = build(&[(
        "",
        "//! App.\n\nimport std::io\n\ntype Point {\n  Point(Int, Int),\n}\n\nfn loud(n: Int) -> Int {\n  io::println(\"checked\")\n  n\n}\n\nfn f(a: Point, b: Point, n: Int) -> Int\n  requires a == b\n  requires \"{a:?}\" != \"\"\n  decreases loud(n)\n{\n  0\n}\n\nfn main() {\n  let _ = f(Point(1, 2), Point(1, 2), 1)\n}\n",
    )]);
    assert_eq!(e0089(&b), 0, "{}", b.rendered());
}
