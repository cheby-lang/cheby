//! Tests of `refactor` (G2 plan §4.2 A): the evaluation-order test
//! (D-498, R-25), the candidates (D-2157), the node a resolve finds, the
//! gates of listing and resolve, and `check_refactor` over `verify`
//! (D-1389, P-1). Front end only, so they run on Windows too (D-1516).

use std::sync::Arc;

use cheby_driver::analysis::{
    BodyRes, DefKind, FileId, FileReport, PlainDiagnostic, Res, TextRange, TextSize, builtin,
};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxTree};

use super::{
    Candidates, Offer, RefactorCx, RefactorOp, Resolved, agrees, body, candidates, case_clear,
    check_refactor, editable, is_pure, last_in_block, node_at, resolve_checked, writes_prelude_ok,
};
use crate::features::ide::Refusal;
use crate::features::ide::actions::{ActionId, FixCx};
use crate::features::ide::habits::tests::case;
use crate::features::ide::rename::RenameError;
use crate::features::ide::rewrite::{Piece, Replacement, Shape, check_draft};

/// The tree of `text`, parsed alone.
#[expect(
    clippy::disallowed_methods,
    reason = "a test's own tree, which no handler reads"
)]
fn tree(text: &str) -> SyntaxTree {
    cheby_syntax::parse(FileId::new(0), Arc::from(text))
        .into_parts()
        .0
}

/// The offset of `n` as a text size.
fn size(n: usize) -> TextSize {
    TextSize::try_from(n).unwrap()
}

/// The start of the first `needle` in `text`, plus `delta`.
fn offset(text: &str, needle: &str, delta: usize) -> TextSize {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} in the text"));
    size(at.checked_add(delta).unwrap())
}

/// The range of the first `needle` in `text`.
fn range(text: &str, needle: &str) -> TextRange {
    let at = offset(text, needle, 0);
    TextRange::new(at, at.checked_add(size(needle.len())).unwrap())
}

/// The cursor at the first `needle` of `text`, `delta` bytes in.
fn cursor(text: &str, needle: &str, delta: usize) -> TextRange {
    TextRange::empty(offset(text, needle, delta))
}

/// The value of the `let` that binds `name`.
fn let_value<'t>(tree: &'t SyntaxTree, name: &str) -> SyntaxNode<'t> {
    tree.root()
        .descendants()
        .filter(|node| node.kind() == K::LET_STMT)
        .find(|node| node.first_child().is_some_and(|pat| pat.text() == name))
        .and_then(|node| node.children().last())
        .unwrap_or_else(|| panic!("a `let {name}`"))
}

const PURE: &str = "//! Expressions for `is_pure`.

const limit: Int = 10

type Point {
  Point { x: Int, y: Int },
}

interface Named {
  fn name(value: Self) -> String
}

type Color {
  Red,
  Green,
}

fn twice(n: Int) -> Int {
  n * 2
}

fn rows(n: Int, p: Point) -> Int {
  fn helper(x: Int) -> Int {
    x
  }
  let literal = 1
  let negative = -5
  let _text = \"plain\"
  let constant = limit
  let _function = twice
  let _ctor = Red
  let local = n
  let _closure = fn(x) { x + 1 }
  let paren = (n)
  let _local_fn = helper
  let call = twice(n)
  let operator = n + 1
  let negated = -n
  let _record = Point { x: 1, y: 2 }
  let _list = [1, 2]
  let _interpolated = \"{n}\"
  let field = p.x
  let _pair = (n, n)
  let _color = Green
  literal + negative + constant + local + paren + call + operator + negated + field
}
";

/// X §6.7's list (D-498): each pure row, and each impure kind.
#[test]
fn is_pure_rows() {
    let case = case("refactor_is_pure", &[("main.cheby", PURE)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let body = body(cx.view, offset(PURE, "let literal", 0)).expect("the body of `rows`");
        for (name, pure) in [
            ("literal", true),
            ("negative", true),
            ("_text", true),
            ("constant", true),
            ("_function", true),
            ("_ctor", true),
            ("local", true),
            ("_closure", true),
            ("paren", true),
            ("_local_fn", true),
            ("call", false),
            ("operator", false),
            ("negated", false),
            ("_record", false),
            ("_list", false),
            ("_interpolated", false),
            ("field", false),
            ("_pair", false),
        ] {
            assert_eq!(
                is_pure(cx.view, body, let_value(tree, name)),
                pure,
                "{name}"
            );
        }
    });
}

/// R-25: a path with no resolver entry is impure, and so is a `Res::Def`
/// of a type, an interface or an interface's function, while a
/// constructor of the builtin module, read through the interfaces the
/// module's check read, is pure.
#[test]
fn is_pure_unresolved() {
    let case = case("refactor_is_pure_unresolved", &[("main.cheby", PURE)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let body = body(cx.view, offset(PURE, "let literal", 0)).unwrap();
        let local = let_value(tree, "local");
        assert!(is_pure(cx.view, body, local));
        assert!(!is_pure(cx.view, &BodyRes::default(), local));
        let path = local.first_child_of_kind(K::PATH).unwrap();
        let resolved = cx.view.resolved().unwrap();
        let own = |kind: DefKind| {
            let (index, _) = resolved
                .items
                .iter_enumerated()
                .find(|(_, item)| item.kind == kind)
                .unwrap_or_else(|| panic!("an item of kind {kind:?}"));
            resolved.def_id(index)
        };
        for (res, pure) in [
            (Res::Def(own(DefKind::Type)), false),
            (Res::Def(own(DefKind::Interface)), false),
            (Res::Def(own(DefKind::InterfaceFn)), false),
            (Res::Def(builtin::INT), false),
            (Res::Def(own(DefKind::Fn)), true),
            (Res::Def(own(DefKind::Const)), true),
            (Res::Def(own(DefKind::Ctor)), true),
            (Res::Def(builtin::SOME), true),
            (Res::Err, false),
        ] {
            let mut fake = BodyRes::default();
            fake.paths.insert(path.id(), res);
            assert_eq!(is_pure(cx.view, &fake, local), pure, "{res:?}");
        }
    });
}

const CANDIDATES: &str = "//! Where refactors are offered.

import std::list
import std::result

fn points(xs: List<Int>, r: Result<Int, String>) -> Result<Int, String> {
  let ys = list::map(xs, fn(x) { x + 1 })
  let total = ys
    |> list::reverse
    |> list::length
  use n <- result::try(r)
  case total > n {
    True => Ok(total)
    False => Ok(n)
  }
}

fn early(n: Int) -> Int {
  guard n > 0 else {
    0
  }
  n
}
";

/// The constructs' texts, kind by kind.
fn texts(found: &Candidates<'_>) -> [Option<String>; 6] {
    let text = |node: Option<SyntaxNode<'_>>| node.map(|node| node.text().to_owned());
    [
        text(found.call),
        text(found.pipe),
        text(found.use_stmt),
        text(found.case),
        text(found.guard),
        text(found.argument),
    ]
}

/// D-2157: an offer only where the cursor or the selection touches the
/// construct's own tokens, never from inside a callback's body, an
/// argument or an arm; a selection of one argument picks it, and any
/// other picks, for each kind, the first token it touches (D-2177).
#[test]
fn candidates_points() {
    let tree = tree(CANDIDATES);
    let at = |range: TextRange| texts(&candidates(&tree, range));
    let map_call = Some("list::map(xs, fn(x) { x + 1 })".to_owned());
    let none: [Option<String>; 6] = Default::default();
    let only = |slot: usize, text: &str| {
        let mut out: [Option<String>; 6] = Default::default();
        out[slot] = Some(text.to_owned());
        out
    };
    // A call: its callee, its parentheses and its commas.
    for point in [
        cursor(CANDIDATES, "list::map(", 7),
        cursor(CANDIDATES, "map(xs", 3),
        cursor(CANDIDATES, "xs, fn", 2),
        cursor(CANDIDATES, "1 })", 3),
    ] {
        assert_eq!(at(point)[0], map_call, "{point:?}");
    }
    // The token that ends at the cursor counts too: after the `)`.
    assert_eq!(
        at(cursor(CANDIDATES, "1 })", 4)),
        only(0, "list::map(xs, fn(x) { x + 1 })")
    );
    // Not from inside an argument, nor from a callback's body.
    assert_eq!(at(cursor(CANDIDATES, "(xs,", 2)), none);
    assert_eq!(at(cursor(CANDIDATES, "x + 1", 2)), none);
    assert_eq!(at(cursor(CANDIDATES, "fn(x) {", 1)), none);
    // A pipe: its `|>` and its stage's callee pick the pipe whose right
    // side is that stage; its left side picks none.
    let inner = "ys\n    |> list::reverse";
    let outer = "ys\n    |> list::reverse\n    |> list::length";
    assert_eq!(
        at(cursor(CANDIDATES, "|> list::reverse", 1)),
        only(1, inner)
    );
    assert_eq!(at(cursor(CANDIDATES, "list::reverse", 8)), only(1, inner));
    assert_eq!(at(cursor(CANDIDATES, "list::length", 8)), only(1, outer));
    assert_eq!(at(cursor(CANDIDATES, "list::length", 12)), only(1, outer));
    assert_eq!(at(cursor(CANDIDATES, "total = ys", 9)), none);
    // A `use` up to its `<-`; its right side is a call's.
    let use_stmt = "use n <- result::try(r)";
    for point in [
        cursor(CANDIDATES, "use n", 1),
        cursor(CANDIDATES, "use n", 4),
        cursor(CANDIDATES, "<- result", 1),
    ] {
        assert_eq!(at(point), only(2, use_stmt), "{point:?}");
    }
    assert_eq!(
        at(cursor(CANDIDATES, "result::try(r)", 10)),
        only(0, "result::try(r)")
    );
    // A `case` up to its `{`, its subject included; not from an arm.
    let case_expr = range(
        CANDIDATES,
        "case total > n {\n    True => Ok(total)\n    False => Ok(n)\n  }",
    );
    let case_text = case_expr.slice(CANDIDATES).unwrap();
    for point in [
        cursor(CANDIDATES, "case total", 2),
        cursor(CANDIDATES, "case total", 7),
        cursor(CANDIDATES, "n {\n    True", 2),
    ] {
        assert_eq!(at(point), only(3, case_text), "{point:?}");
    }
    assert_eq!(at(cursor(CANDIDATES, "Ok(total)", 4)), none);
    assert_eq!(at(cursor(CANDIDATES, "Ok(total)", 1)), only(0, "Ok(total)"));
    assert_eq!(at(cursor(CANDIDATES, "=> Ok(total)", 1)), none);
    // A selection over two calls picks the first in source order (D-2177).
    assert_eq!(
        at(range(CANDIDATES, "Ok(total)\n    False => Ok(n)")),
        only(0, "Ok(total)")
    );
    // A `guard` up to its `else` block's `{`; not from inside the block.
    let guard_text = "guard n > 0 else {\n    0\n  }";
    for point in [
        cursor(CANDIDATES, "guard n", 2),
        cursor(CANDIDATES, "else {", 2),
        cursor(CANDIDATES, "else {", 5),
    ] {
        assert_eq!(at(point), only(4, guard_text), "{point:?}");
    }
    assert_eq!(at(cursor(CANDIDATES, "    0\n  }", 4)), none);
    // A selection of exactly one argument, white space aside.
    let xs = range(CANDIDATES, "(xs,");
    let xs = TextRange::new(xs.start() + 1, xs.end() - 1);
    let mut want = only(0, "list::map(xs, fn(x) { x + 1 })");
    want[5] = Some("xs".to_owned());
    assert_eq!(at(xs), want);
    let closure = range(CANDIDATES, " fn(x) { x + 1 }");
    want[5] = Some("fn(x) { x + 1 }".to_owned());
    assert_eq!(at(closure), want);
    // Two arguments are no argument: the call comes from its comma.
    let both = range(CANDIDATES, "xs, fn(x) { x + 1 }");
    assert_eq!(at(both), only(0, "list::map(xs, fn(x) { x + 1 })"));
}

/// D-2157 beyond the main fixture: a hole, a `const` initializer
/// (D-2158) and a `let guard`.
#[test]
fn candidates_points_elsewhere() {
    let none: [Option<String>; 6] = Default::default();
    let only = |slot: usize, text: &str| {
        let mut out = none.clone();
        out[slot] = Some(text.to_owned());
        out
    };
    // A `_` is no argument to pipe: the call comes from the `(` that the
    // selection touches, with no argument.
    let hole = tree(HOLE);
    assert_eq!(
        texts(&candidates(&hole, range(HOLE, "_"))),
        only(0, "list::map(_, fn(x) { x + 1 })")
    );
    // A `const` initializer is a body like any other (D-2158).
    let constant = tree(CONSTANT);
    assert_eq!(
        texts(&candidates(&constant, cursor(CONSTANT, "list::length(", 7))),
        only(0, "list::length([1, 2])")
    );
    // A `let guard` is a `guard`.
    let let_guard = tree(LET_GUARD);
    let guard_text = "let guard [first, ..] = xs else {\n    0\n  }";
    for point in [
        cursor(LET_GUARD, "let guard [", 1),
        cursor(LET_GUARD, "let guard [", 5),
        cursor(LET_GUARD, "= xs", 3),
    ] {
        assert_eq!(
            texts(&candidates(&let_guard, point)),
            only(4, guard_text),
            "{point:?}"
        );
    }
}

const HOLE: &str = "//! A hole in a pipe.

import std::list

fn bump(xs: List<Int>) -> List<Int> {
  xs
  |> list::map(_, fn(x) { x + 1 })
}
";

const CONSTANT: &str = "//! A call in a constant's initializer.

import std::list

const size: Int = list::length([1, 2])

fn get() -> Int {
  size
}
";

const LET_GUARD: &str = "//! A `let guard`.

fn first_or_zero(xs: List<Int>) -> Int {
  let guard [first, ..] = xs else {
    0
  }
  first
}
";

/// A selection that starts above a function reads the body of the
/// construct it picks, as resolve reads it, not the body at the
/// selection's start, which is none.
#[test]
fn body_is_the_candidates() {
    let case = case("refactor_body_at", &[("main.cheby", CANDIDATES)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let start = offset(CANDIDATES, "\nfn early", 0);
        let selection = TextRange::new(start, offset(CANDIDATES, "guard n", 3));
        let guard = candidates(tree, selection).guard.expect("the guard");
        let own = body(cx.view, offset(CANDIDATES, "guard n", 0)).expect("the body of `early`");
        let rcx = RefactorCx { fix: cx, tree };
        assert!(rcx.body(guard).is_some_and(|read| std::ptr::eq(read, own)));
        assert!(body(cx.view, start).is_none());
    });
}

/// An offer is listed only where resolve finds its candidate: the call at
/// its start, the outermost pipe of a stage's pipeline (L-4), never the
/// call around a call in a callee (D-2160).
#[test]
fn listing_agrees_with_resolve() {
    let offer = |op, at| Offer {
        op,
        at,
        title: String::new(),
        drops_comment: false,
    };
    let to_pipe = RefactorOp::CallToPipe { arg: 0 };
    let pipes = tree(CANDIDATES);
    let map = offset(CANDIDATES, "list::map(", 0);
    let found = candidates(&pipes, TextRange::empty(map + 2));
    assert!(agrees(&pipes, &found, &offer(to_pipe, map)));
    assert!(!agrees(&pipes, &found, &offer(to_pipe, map + 1)));
    assert!(!agrees(
        &pipes,
        &found,
        &offer(RefactorOp::UseToCallback, map)
    ));
    let ys = offset(CANDIDATES, "ys\n    |>", 0);
    let found = candidates(&pipes, cursor(CANDIDATES, "|> list::reverse", 1));
    let stage = RefactorOp::StageToCall { stage: 0 };
    assert!(agrees(&pipes, &found, &offer(stage, ys)));
    let nodes = tree(NODES);
    let adder = offset(NODES, "adder(1)(2)", 0);
    let found = candidates(&nodes, TextRange::empty(adder + 1));
    assert_eq!(
        found.call.map(|call| call.text().to_owned()),
        Some("adder(1)".to_owned())
    );
    assert!(!agrees(&nodes, &found, &offer(to_pipe, adder)));
}

const NODES: &str = "//! Nodes at an offset.

fn adder(a: Int) -> fn(Int) -> Int {
  fn(b) { a + b }
}

fn sum() -> Int {
  let three = adder(1)(2)
  three
}
";

/// A resolve's node: the outermost of the op's kind that starts at `at`,
/// the pipeline's outermost pipe (L-4), and nothing of another kind.
#[test]
fn node_at_takes_the_outermost() {
    let candidates_tree = tree(CANDIDATES);
    let ys = offset(CANDIDATES, "ys\n    |>", 0);
    let pipeline = node_at(&candidates_tree, ys, RefactorOp::PipelineToCalls).unwrap();
    assert_eq!(
        pipeline.text(),
        "ys\n    |> list::reverse\n    |> list::length"
    );
    let stage = node_at(&candidates_tree, ys, RefactorOp::StageToCall { stage: 0 }).unwrap();
    assert_eq!(stage, pipeline);
    let map = offset(CANDIDATES, "list::map(", 0);
    let call = node_at(&candidates_tree, map, RefactorOp::CallToPipe { arg: 0 }).unwrap();
    assert_eq!(call.kind(), K::CALL_EXPR);
    assert!(node_at(&candidates_tree, map, RefactorOp::CaseToGuard).is_none());
    assert!(node_at(&candidates_tree, map + 1, RefactorOp::CallToPipe { arg: 0 }).is_none());
    let guard = offset(CANDIDATES, "guard n", 0);
    assert!(node_at(&candidates_tree, guard, RefactorOp::GuardToCase).is_some());
    let use_stmt = offset(CANDIDATES, "use n", 0);
    assert!(node_at(&candidates_tree, use_stmt, RefactorOp::UseToCallback).is_some());
    let nodes = tree(NODES);
    let adder = offset(NODES, "adder(1)(2)", 0);
    let outer = node_at(&nodes, adder, RefactorOp::CallToPipe { arg: 0 }).unwrap();
    assert_eq!(outer.text(), "adder(1)(2)");
}

/// `last_in_block`: the last statement of a block, and nothing else.
#[test]
fn last_in_block_rows() {
    let tree = tree(CANDIDATES);
    let node = |needle: &str| {
        let at = offset(CANDIDATES, needle, 0);
        tree.root()
            .descendants()
            .find(|node| {
                node.text_range().start() == at
                    && node.parent().is_some_and(|p| p.kind() == K::BLOCK)
            })
            .unwrap_or_else(|| panic!("a statement at {needle:?}"))
    };
    assert!(last_in_block(node("case total")).is_some());
    assert!(last_in_block(node("use n")).is_none());
    assert!(last_in_block(node("guard n")).is_none());
    assert!(last_in_block(node("n\n}\n")).is_some());
    // An expression inside a statement is no statement.
    let map = tree
        .root()
        .descendants()
        .find(|node| node.kind() == K::CALL_EXPR)
        .unwrap();
    assert!(last_in_block(map).is_none());
}

const CLEAR: &str = "//! Two cases, one with a warning.

fn first(n: Int) -> Int {
  case n > 0 {
    True => {
      let unused = 1
      n
    }
    False => 0
  }
}

fn second(n: Int) -> Int {
  case n > 0 {
    True => n
    False => 0
  }
}
";

/// D-2163: `case` to guard waits for a current report with no
/// diagnostic, a warning included, in the `case`.
#[test]
fn case_clear_rows() {
    let case = case("refactor_case_clear", &[("main.cheby", CLEAR)]);
    // Each `case` from its keyword to its closing brace.
    let whole = |head: &str| {
        let start = offset(CLEAR, head, 0);
        let tail = TextRange::new(start, size(CLEAR.len()))
            .slice(CLEAR)
            .unwrap();
        let len = tail.find("\n  }\n").unwrap().checked_add(4).unwrap();
        TextRange::new(start, start.checked_add(size(len)).unwrap())
    };
    let first = whole("case n > 0 {\n    True => {");
    let second = whole("case n > 0 {\n    True => n");
    assert!(first.slice(CLEAR).unwrap().ends_with("False => 0\n  }"));
    case.with(&[], |cx| {
        assert!(!case_clear(cx, first));
        assert!(case_clear(cx, second));
        // A report that lags the text is no report (D-1685).
        let lagging = FixCx {
            report: None,
            ..*cx
        };
        assert!(!case_clear(&lagging, second));
        // A report with one diagnostic at `at`, a copy of the first.
        let report = cx.report.unwrap();
        let forged = |at: TextRange| FileReport {
            text: Arc::clone(&report.text),
            origin: report.origin,
            version: report.version,
            hash: report.hash,
            diagnostics: vec![PlainDiagnostic {
                range: Some(at),
                ..report.diagnostics[0].clone()
            }],
        };
        let (start, end) = (second.start(), second.end());
        for (at, clear) in [
            (TextRange::new(start - 2, start), true),
            (TextRange::new(end, end + 1), true),
            (TextRange::new(start, start + 1), false),
            (TextRange::new(end - 1, end), false),
            (TextRange::empty(start), false),
            (TextRange::empty(end), false),
            (TextRange::empty(start - 1), true),
            (TextRange::empty(end + 1), true),
        ] {
            let report = forged(at);
            let one = FixCx {
                report: Some(&report),
                ..*cx
            };
            assert_eq!(case_clear(&one, second), clear, "{at:?}");
        }
    });
}

/// D-2178: a report that counts as substituted, because a file of the
/// package is broken, cut or lost (D-1739), clears no `case`, though it is
/// current and holds no diagnostic over it.
#[test]
fn case_clear_waits_while_substituted() {
    let case = case("refactor_case_substituted", &[("main.cheby", CLEAR)]);
    let start = offset(CLEAR, "case n > 0 {\n    True => n", 0);
    let end = CLEAR
        .rfind("\n  }\n")
        .and_then(|at| at.checked_add(4))
        .unwrap();
    let second = TextRange::new(start, size(end));
    assert!(second.slice(CLEAR).unwrap().ends_with("False => 0\n  }"));
    case.with(&[], |cx| {
        assert!(!cx.substituted);
        assert!(case_clear(cx, second));
        let substituted = FixCx {
            substituted: true,
            ..*cx
        };
        assert!(!case_clear(&substituted, second));
    });
}

const HIDES: &str = "//! A module with its own `True`, `Nil` and `Some`.

type Flag {
  True,
  Nil,
  Some,
}

fn flag() -> Flag {
  True
}
";

/// D-1678: no prelude constructor written where the module hides it, and
/// no word the check does not know.
#[test]
fn writes_prelude_ok_rows() {
    let hides = case("refactor_prelude_hidden", &[("main.cheby", HIDES)]);
    hides.with(&[], |cx| {
        assert!(!writes_prelude_ok(cx, 0, &["True"]));
        assert!(!writes_prelude_ok(cx, 0, &["Nil"]));
        assert!(!writes_prelude_ok(cx, 0, &["Some"]));
        assert!(writes_prelude_ok(cx, 0, &["False"]));
        assert!(writes_prelude_ok(cx, 0, &["None", "Ok", "Err"]));
        assert!(!writes_prelude_ok(cx, 0, &["False", "True"]));
    });
    let plain = case("refactor_prelude_plain", &[("main.cheby", CLEAR)]);
    plain.with(&[], |cx| {
        assert!(writes_prelude_ok(
            cx,
            0,
            &["True", "False", "Nil", "Some", "None", "Ok", "Err"]
        ));
        assert!(!writes_prelude_ok(cx, 0, &["Flag"]));
        assert!(!writes_prelude_ok(cx, 0, &["True", "Maybe"]));
    });
}

/// A file with a grammar error.
const BROKEN: &str = "//! A broken file.\n\nfn f() -> Int {\n  g(1\n}\n";

/// The gates: nothing in a file with a grammar error, whose snapshot holds
/// another text (D-1357, X §1.3); a resolve of an id that is not a
/// refactor's, or whose node is gone, is refused.
#[test]
fn resolve_refuses_a_gone_node() {
    let gone = Err(Refusal("the rewrite is no longer offered here".to_owned()));
    let clean = case("refactor_gone", &[("main.cheby", CANDIDATES)]);
    clean.with(&[], |cx| {
        assert!(editable(cx).is_some());
        // A tree of another text than the snapshot's.
        let other = FixCx {
            text: "//! Another text.\n",
            ..*cx
        };
        assert!(editable(&other).is_none());
        let at = offset(CANDIDATES, "let ys", 0);
        let refactor = |op| ActionId::Refactor { op, at };
        let empty = TextRange::empty(0);
        assert_eq!(
            resolve_checked(cx, empty, &ActionId::Habit { index: 0 }),
            gone
        );
        assert_eq!(
            resolve_checked(cx, empty, &refactor(RefactorOp::CallToPipe { arg: 0 })),
            gone
        );
        assert_eq!(
            resolve_checked(cx, empty, &refactor(RefactorOp::CaseToGuard)),
            gone
        );
    });
    let broken = case("refactor_broken", &[("main.cheby", BROKEN)]);
    broken.with(&[], |cx| {
        assert!(editable(cx).is_none());
        let at = offset(BROKEN, "g(1", 0);
        let id = ActionId::Refactor {
            op: RefactorOp::CallToPipe { arg: 0 },
            at,
        };
        assert_eq!(resolve_checked(cx, TextRange::empty(0), &id), gone);
    });
}

/// A `Resolved` of `replacements` in the request's file.
fn resolved(cx: &FixCx<'_>, replacements: &[Replacement]) -> Resolved {
    let tree = cx.view.tree().unwrap();
    let drafted = check_draft(tree, cx.text, replacements, Shape::Any).unwrap();
    let path = cx.path().unwrap().to_path_buf();
    Resolved {
        edits: drafted
            .edits
            .into_iter()
            .map(|(range, replacement)| cheby_driver::analysis::PlainEdit {
                path: path.clone(),
                range,
                replacement,
            })
            .collect(),
        written: drafted
            .written
            .into_iter()
            .map(|range| (path.clone(), range))
            .collect(),
    }
}

const OLD_ERROR: &str = "//! An old error in a block that moves into a closure.

import std::result

fn f(r: Result<Int, String>) -> Result<Int, String> {
  use x <- result::try(r)
  let y = x + \"one\"
  Ok(y)
}
";

const ELSEWHERE: &str = "//! An old error elsewhere.

fn f(n: Int) -> Int {
  let _a = missing
  n
}

fn g(n: Int) -> Int {
  n
}
";

/// P-1: an error that stood before in a kept slice, a type error in a
/// block moved into a closure, keeps its entry and passes; an error in a
/// written piece is new, also when an identical one stands elsewhere, and
/// also when the same edit removes an identical one, which only the
/// written ranges tell apart.
#[test]
fn check_refactor_keeps_old_errors() {
    let old = case("refactor_old_error", &[("main.cheby", OLD_ERROR)]);
    old.with(&[], |cx| {
        let statement = range(
            OLD_ERROR,
            "use x <- result::try(r)\n  let y = x + \"one\"\n  Ok(y)",
        );
        let rest = range(OLD_ERROR, "let y = x + \"one\"\n  Ok(y)");
        let callee = range(OLD_ERROR, "result::try");
        let argument = TextRange::at(callee.end() + 1, 1);
        let binder = TextRange::at(offset(OLD_ERROR, "use x", 4), 1);
        let replacement = Replacement {
            range: statement,
            pieces: vec![
                Piece::Kept(callee),
                Piece::Written("(".to_owned()),
                Piece::Kept(argument),
                Piece::Written(", fn(".to_owned()),
                Piece::Kept(binder),
                Piece::Written(") {\n".to_owned()),
                Piece::Kept(rest),
                Piece::Written("\n})".to_owned()),
            ],
        };
        let moved = resolved(cx, &[replacement]);
        assert_eq!(check_refactor(cx.analyzed, &moved), Ok(()));
    });
    let elsewhere = case("refactor_error_elsewhere", &[("main.cheby", ELSEWHERE)]);
    elsewhere.with(&[], |cx| {
        let refused = |out: Result<(), RenameError>| match out {
            Err(RenameError::Refused(refusal)) => refusal.0,
            other => panic!("not refused: {other:?}"),
        };
        // An identical error stands in `f`; `g` gains a new one.
        let g_body = ELSEWHERE.rfind("  n\n}").unwrap() + 2;
        let written = Replacement {
            range: TextRange::at(size(g_body), 1),
            pieces: vec![Piece::Written("missing".to_owned())],
        };
        let message = refused(check_refactor(cx.analyzed, &resolved(cx, &[written])));
        assert!(
            message.starts_with("Applying the rewrite would cause"),
            "{message}"
        );
        // The same error written where it stood: only the written range
        // tells the new error from the old.
        let same = Replacement {
            range: range(ELSEWHERE, "missing"),
            pieces: vec![Piece::Written("missing".to_owned())],
        };
        let rewritten = resolved(cx, &[same]);
        let message = refused(check_refactor(cx.analyzed, &rewritten));
        assert!(
            message.starts_with("Applying the rewrite would cause"),
            "{message}"
        );
        let unmarked = Resolved {
            written: Vec::new(),
            ..rewritten
        };
        assert_eq!(check_refactor(cx.analyzed, &unmarked), Ok(()));
    });
}
