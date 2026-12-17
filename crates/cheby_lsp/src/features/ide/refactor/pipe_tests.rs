//! Tests of `refactor::pipe` (G2 plan §4.3 B): call to pipe, calls to
//! pipeline, stage to call and pipeline to calls, their order rule
//! (D-498), where they are offered (D-2157, D-2160, D-2162), their W0015
//! rule at listing and at resolve (D-1954, D-2161), parentheses by reparse
//! (R-16, P-11), the comments they keep (D-1401, R-2), and round trips
//! through `cheby fmt`. Front end only, so they run on Windows too
//! (D-1516).

use std::fmt::Write as _;
use std::sync::Arc;

use cheby_driver::analysis::{Globals, PlainEdit, StdBase, TextRange, TextSize};

use super::super::{RefactorCx, RefactorOp, provide, resolve_checked};
use super::{Statement, ToPipe, parenthesized, pipeline, to_calls};
use crate::features::ide::Refusal;
use crate::features::ide::actions::{ActionId, ActionKind, ESCAPE_UNIT_LIMIT, FixCx};
use crate::features::ide::habits::tests::case;
use crate::features::ide::rewrite::Piece;
use crate::features::stdlib::StdService;
use crate::features::{Analyzed, CancelToken};

/// The functions every fixture calls.
const PRELUDE: &str = "//! Calls and pipes.

type Point {
  Point { x: Int },
}

fn f(n: Int) -> Int {
  n + 1
}

fn g(n: Int) -> Int {
  n * 2
}

fn h(n: Int) -> Int {
  n - 3
}

fn k(n: Int) -> Int {
  n + 4
}

fn m(n: Int) -> Int {
  n * 5
}

fn add(a: Int, b: Int) -> Int {
  a + b
}

fn less(b: Bool) -> Int {
  case b {
    True => 1
    False => 0
  }
}

fn x() -> Int {
  7
}

fn adder(n: Int) -> fn(Int) -> Int {
  fn(a) { a + n }
}

fn mk(n: Int) -> fn(Int, Int) -> Int {
  fn(a, b) { a + b + n }
}

fn px(p: Point) -> Int {
  p.x
}

fn pt(n: Int) -> Point {
  Point { x: n }
}
";

/// Calls, one per row.
const CALLS: &str = "fn calls(a: Int, b: Int) -> Int {
  let one = f(a)
  let two = add(a, 1)
  let three = h(g(f(a)))
  let four = g(
    a
    |> f,
  )
  let five = f(-a)
  let six = f(a) + 1
  let seven = -f(a)
  let eight = mk(1)(a, b)
  let nine = pt(a).x
  let ten = less(a < b)
  let eleven = add(a, b)
  let twelve = add(x(), x())
  let thirteen = add(x(), 1)
  let fourteen = adder(1)(a)
  let fifteen = adder(1)(x())
  let sixteen = case px(Point { x: 0 }) {
    0 => 1
    _ => 2
  }
  one +
    two +
    three +
    four +
    five +
    six +
    seven +
    eight +
    nine +
    ten +
    eleven +
    twelve +
    thirteen +
    fourteen +
    fifteen +
    sixteen
}
";

/// Pipelines, one per row.
const PIPES: &str = "fn pipes(a: Int) -> Result<Int, Int> {
  let one = a
    |> g
    |> f
    |> h
  let two = a
    |> add(_, 1)
  let three = x()
    |> add(x(), _)
  let four = x()
    |> mk(1)(_, 2)
  let five = x()
    |> add(_, 2)
  let six = a
    |> (adder(1))
  let seven = x()
    |> (adder(1))
  let eight = a
    |> f
    |> g
    |> h
    |> k
  let nine = k(
    a
    |> f
    |> g
    |> h,
  )
  let ten = a
    |> f
    |> g
    |> h
    |> k
    |> m
  let eleven = k(
    a
    |> f
    |> g
    |> h
    |> m,
  )
  let twelve = a
    |> mk(1)(_, 2)
  let thirteen = x()
    |> (add)(_, 2)
  Ok(
    a
    |> f
    |> g
    |> h,
  )
}
";

/// Comments in every gap (G2 plan §4.3 B).
const COMMENTS: &str = "fn comments(a: Int, b: Int) -> Int {
  let one = f(
    a, // the input
  )
  let two = add(
    // lead
    a,
    b,
  )
  let three = add(
    a, // first
    b,
  )
  let four = a // head
    |> g
    |> f
  let five = a
    |> g // stage
    |> f
    |> h
  let six = add(
    f(
      // inside
      a,
    ),
    b,
  )
  one + two + three + four + five + six
}
";

/// Calls under an operator that binds less tightly than `|>`.
const LOOSE: &str = "fn loose(a: Int, b: Int) -> Bool {
  let one = f(a) == b
  let two = b == f(a)
  one && two
}
";

/// The fixture's text: the prelude, then `body`.
fn source(body: &str) -> String {
    format!("{PRELUDE}\n{body}")
}

/// The offset of the first `needle` after the only `anchor` of `text`, plus
/// `delta`.
fn point(text: &str, anchor: &str, needle: &str, delta: usize) -> TextSize {
    assert_eq!(text.matches(anchor).count(), 1, "{anchor:?} occurs once");
    let from = text.find(anchor).unwrap();
    let rel = text
        .get(from..)
        .and_then(|rest| rest.find(needle))
        .unwrap_or_else(|| panic!("{needle:?} after {anchor:?}"));
    let at = from.checked_add(rel).and_then(|at| at.checked_add(delta));
    TextSize::try_from(at.unwrap()).unwrap()
}

/// The cursor at `point`.
fn cursor(text: &str, anchor: &str, needle: &str, delta: usize) -> TextRange {
    TextRange::empty(point(text, anchor, needle, delta))
}

/// The range of the first `needle` after the only `anchor`.
fn selection(text: &str, anchor: &str, needle: &str) -> TextRange {
    let start = point(text, anchor, needle, 0);
    TextRange::at(start, TextSize::try_from(needle.len()).unwrap())
}

/// The rewrites listed at `range`, without those that move code (D-2417):
/// title, op and whether disabled.
fn listed(cx: &FixCx<'_>, range: TextRange) -> Vec<(String, RefactorOp, bool)> {
    provide(cx, range, &[])
        .into_iter()
        .filter(|action| action.kind == ActionKind::RefactorRewrite)
        .filter_map(|action| match action.data {
            Some(ActionId::Refactor { op, .. }) => {
                Some((action.title, op, action.disabled.is_some()))
            }
            _ => None,
        })
        .collect()
}

/// The titles listed at `range`.
fn titles(cx: &FixCx<'_>, range: TextRange) -> Vec<String> {
    listed(cx, range)
        .into_iter()
        .map(|(title, ..)| title)
        .collect()
}

/// The id of the refactor titled `title` at `range`.
fn id_of(cx: &FixCx<'_>, range: TextRange, title: &str) -> ActionId {
    provide(cx, range, &[])
        .into_iter()
        .find(|action| action.title == title)
        .and_then(|action| action.data)
        .unwrap_or_else(|| panic!("{title:?} at {range:?}"))
}

/// `text` with `edits` applied.
fn apply(text: &str, edits: &[PlainEdit]) -> String {
    let mut sorted: Vec<&PlainEdit> = edits.iter().collect();
    sorted.sort_by_key(|edit| edit.range.start());
    let mut out = String::new();
    let mut at = 0_usize;
    for edit in sorted {
        let start = usize::try_from(edit.range.start()).unwrap();
        out.push_str(text.get(at..start).unwrap());
        out.push_str(&edit.replacement);
        at = usize::try_from(edit.range.end()).unwrap();
    }
    out.push_str(text.get(at..).unwrap());
    out
}

/// The text after the refactor titled `title`, listed at `range` and
/// resolved with `resolve_at` as the request's range (P-2), unformatted.
fn rewritten(cx: &FixCx<'_>, range: TextRange, title: &str, resolve_at: TextRange) -> String {
    let id = id_of(cx, range, title);
    let resolved = resolve_checked(cx, resolve_at, &id).unwrap_or_else(|r| panic!("{r:?}"));
    apply(cx.text, &resolved.edits)
}

/// `text` in `cheby fmt`'s form.
fn formatted(text: &str) -> String {
    cheby_fmt::format_source(text, cheby_fmt::WIDTH).unwrap()
}

/// The text after the refactor titled `title`, listed at the start of the first
/// `needle` after `anchor` in a package whose `main.cheby` is `text`, and
/// resolved there, unformatted.
fn rewritten_in(name: &str, text: &str, anchor: &str, needle: &str, title: &str) -> String {
    case(name, &[("main.cheby", text)]).with(&[], |cx| {
        let at = cursor(text, anchor, needle, 0);
        rewritten(cx, at, title, at)
    })
}

/// The fixtures are in `cheby fmt`'s form, so a round trip can end where it
/// started.
#[test]
fn fixtures_are_formatted() {
    for body in [CALLS, PIPES, COMMENTS, LOOSE] {
        let text = source(body);
        assert_eq!(formatted(&text), text);
    }
}

/// Call to pipe and pipe to call on a path callee, there and back through
/// `cheby fmt`: `f(a)` and `add(a, 1)` (X §6.7, D-498).
#[test]
fn call_and_pipe_round_trip() {
    let text = source(CALLS);
    let piped = rewritten_in(
        "pipe_trip_one",
        &text,
        "let one =",
        "f(a)",
        "Rewrite as a pipe",
    );
    assert!(piped.contains("let one = a |> f\n"), "{piped}");
    let piped = formatted(&piped);
    let back = rewritten_in(
        "pipe_trip_back",
        &piped,
        "let one =",
        "|> f",
        "Rewrite as calls",
    );
    assert_eq!(formatted(&back), text);
    let holed = rewritten_in(
        "pipe_trip_two",
        &text,
        "let two =",
        "add(",
        "Rewrite as a pipe",
    );
    assert!(holed.contains("let two = a |> add(_, 1)\n"), "{holed}");
    let holed = formatted(&holed);
    let back = rewritten_in(
        "pipe_trip_hole",
        &holed,
        "let two =",
        "|> add",
        "Rewrite as calls",
    );
    assert_eq!(formatted(&back), text);
}

/// Calls to pipeline and pipeline to calls, there and back: `h(g(f(a)))`
/// becomes three stages with no parentheses on the left pipes.
#[test]
fn calls_and_pipeline_round_trip() {
    let text = source(CALLS);
    let at = cursor(&text, "let three =", "h(", 0);
    let (titles_at, piped) = case("pipe_calls", &[("main.cheby", &text)]).with(&[], |cx| {
        (
            titles(cx, at),
            rewritten(cx, at, "Rewrite as a pipeline", at),
        )
    });
    assert_eq!(titles_at, ["Rewrite as a pipe", "Rewrite as a pipeline"]);
    assert!(piped.contains("let three = a |> f |> g |> h\n"), "{piped}");
    let piped = formatted(&piped);
    let back = rewritten_in(
        "pipe_calls_back",
        &piped,
        "let three =",
        "|> h",
        "Rewrite as calls",
    );
    assert_eq!(formatted(&back), text);
}

/// No parentheses where the pipe binds as written: a pipe as the piped
/// argument, `g(a |> f)`, and a negated local, `f(-a)`. Calls to
/// pipeline takes two steps or more, so `f(a)` gets call to pipe alone.
#[test]
fn left_pipe_needs_no_parentheses() {
    let text = source(CALLS);
    let piped = rewritten_in(
        "pipe_left_pipe",
        &text,
        "let four =",
        "g(",
        "Rewrite as a pipe",
    );
    assert!(piped.contains("let four = a\n    |> f |> g\n"), "{piped}");
    let negated = rewritten_in(
        "pipe_negated",
        &text,
        "let five =",
        "f(",
        "Rewrite as a pipe",
    );
    assert!(negated.contains("let five = -a |> f\n"), "{negated}");
}

/// D-2160: no call to pipe on a call under `+`, under a prefix operator,
/// as a callee or as a receiver (P-11), while a call under `<` binds less
/// tightly than `|>` and keeps it.
#[test]
fn pipe_not_offered_where_it_needs_parentheses() {
    let text = source(CALLS);
    case("pipe_operands", &[("main.cheby", &text)]).with(&[], |cx| {
        for (anchor, needle) in [
            ("let six =", "f("),
            ("let seven =", "f("),
            ("let eight =", "mk("),
            ("let nine =", "pt("),
        ] {
            assert_eq!(
                titles(cx, cursor(&text, anchor, needle, 0)),
                Vec::<String>::new(),
                "{anchor}"
            );
        }
        // The outer call of `mk(1)(a, b)`, from its own comma, is offered.
        assert_eq!(
            titles(cx, cursor(&text, "let eight =", ", b)", 0)),
            ["Rewrite as a pipe"]
        );
    });
    // Under `==`, on either side, the pipe binds first: no parentheses.
    let text = source(LOOSE);
    for (anchor, written) in [
        ("let one =", "let one = a |> f == b\n"),
        ("let two =", "let two = b == a |> f\n"),
    ] {
        let out = rewritten_in("pipe_loose", &text, anchor, "f(", "Rewrite as a pipe");
        assert!(out.contains(written), "{out}");
    }
}

/// The parentheses that remain, decided by reparsing (R-16): a piped
/// argument that binds less tightly than `|>`, `less(a < b)`, and a `case`
/// subject whose argument is a record, which a subject cannot start with
/// unparenthesized (Appendix A's `subject_expr`).
#[test]
fn pipe_parentheses_by_reparse() {
    let text = source(CALLS);
    let less = rewritten_in(
        "pipe_less",
        &text,
        "let ten =",
        "less(",
        "Rewrite as a pipe",
    );
    assert!(less.contains("let ten = (a < b) |> less\n"), "{less}");
    let subject = rewritten_in(
        "pipe_subject",
        &text,
        "let sixteen =",
        "px(",
        "Rewrite as a pipe",
    );
    assert!(
        subject.contains("let sixteen = case (Point { x: 0 }) |> px {\n"),
        "{subject}"
    );
    // Back, the parentheses go with the pipe.
    let back = rewritten_in(
        "pipe_less_back",
        &formatted(&less),
        "let ten =",
        "|> less",
        "Rewrite as calls",
    );
    assert_eq!(formatted(&back), text);
}

/// P-11: a pipe that would need parentheses around itself is refused on
/// resolve, the case D-2160's listing test leaves out.
#[test]
fn reparse_refuses_a_pipe_as_an_operand() {
    let text = source(CALLS);
    case("pipe_operand_refused", &[("main.cheby", &text)]).with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let start = point(&text, "let six =", "f(a)", 0);
        let call = tree
            .root()
            .descendants()
            .find(|node| {
                node.text_range().start() == start
                    && node.kind() == cheby_syntax::SyntaxKind::CALL_EXPR
            })
            .unwrap();
        let argument = call.descendants().find(|node| node.text() == "a").unwrap();
        let plan = ToPipe {
            call,
            piped: argument,
            stages: vec![vec![Piece::Kept(call.first_child().unwrap().text_range())]],
        };
        assert_eq!(
            parenthesized(tree, &plan),
            Err(Refusal(
                "the rewrite would need parentheses around the pipe".to_owned()
            ))
        );
        // And resolve refuses call to pipe there, which listing never offers.
        let id = ActionId::Refactor {
            op: RefactorOp::CallToPipe { arg: 0 },
            at: start,
        };
        assert_eq!(
            resolve_checked(cx, TextRange::empty(start), &id),
            Err(Refusal("the rewrite is no longer offered here".to_owned()))
        );
    });
}

/// P-2: the second argument of `add(a, b)` selected is piped with the hole
/// where it stood, and a resolve with another range still pipes it.
#[test]
fn pipe_selected_argument() {
    let text = source(CALLS);
    case("pipe_selected", &[("main.cheby", &text)]).with(&[], |cx| {
        let b = selection(&text, "let eleven =", "b)");
        let b = TextRange::at(b.start(), 1);
        assert_eq!(
            listed(cx, b),
            [(
                "Rewrite as a pipe".to_owned(),
                RefactorOp::CallToPipe { arg: 1 },
                false
            )]
        );
        let out = rewritten(cx, b, "Rewrite as a pipe", TextRange::empty(0));
        assert!(out.contains("let eleven = b |> add(a, _)\n"), "{out}");
    });
}

/// D-498: the piped argument moves before the callee and the arguments
/// before it, so call to pipe needs it pure or them pure. With one
/// argument and a callee that is not a path, it needs the argument pure.
#[test]
fn pipe_order_of_evaluation() {
    let text = source(CALLS);
    case("pipe_order", &[("main.cheby", &text)]).with(&[], |cx| {
        let none: Vec<String> = Vec::new();
        // `add(x(), x())` with the second selected: neither side is pure.
        let second = selection(&text, "let twelve =", "x())");
        let second = TextRange::at(second.start(), 3);
        assert_eq!(titles(cx, second), none);
        // `add(x(), 1)` with `1` selected: the argument is pure.
        let one = TextRange::at(point(&text, "let thirteen =", "1)", 0), 1);
        assert_eq!(titles(cx, one), ["Rewrite as a pipe"]);
        let out = rewritten(cx, one, "Rewrite as a pipe", one);
        assert!(out.contains("let thirteen = 1 |> add(x(), _)\n"), "{out}");
        // The first argument with a path callee moves nothing.
        let first = TextRange::at(point(&text, "let thirteen =", "x()", 0), 3);
        assert_eq!(titles(cx, first), ["Rewrite as a pipe"]);
        // `adder(1)(a)`: a pure argument, piped to the callee in parentheses.
        let pure = TextRange::at(point(&text, "let fourteen =", "a)", 0), 1);
        assert_eq!(titles(cx, pure), ["Rewrite as a pipe"]);
        let out = rewritten(cx, pure, "Rewrite as a pipe", pure);
        assert!(out.contains("let fourteen = a |> (adder(1))\n"), "{out}");
        // `adder(1)(x())`: not offered.
        let impure = TextRange::at(point(&text, "let fifteen =", "x())", 0), 3);
        assert_eq!(titles(cx, impure), none);
    });
}

/// Pipe to call, row by row (X §6.7): a hole with an argument before it,
/// a callee that is not a path, and a call with no hole (E0028) or with an
/// impure argument before the hole, which get nothing. A first hole on a
/// callee that is not a path is offered when the left side or the callee
/// is pure, and refused only when neither is (D-2176).
#[test]
fn pipe_to_call_rows() {
    let text = source(PIPES);
    case("pipe_to_call", &[("main.cheby", &text)]).with(&[], |cx| {
        let calls = ["Rewrite as calls"];
        let none: Vec<String> = Vec::new();
        let two = cursor(&text, "let two =", "|>", 0);
        assert_eq!(titles(cx, two), calls);
        let out = rewritten(cx, two, "Rewrite as calls", two);
        assert!(out.contains("let two = add(a, 1)\n"), "{out}");
        // `x() |> add(x(), _)`: both sides impure.
        assert_eq!(titles(cx, cursor(&text, "let three =", "|>", 0)), none);
        // S-3: `x() |> mk(1)(_, 2)` needs a path or a pure callee for its
        // first hole, its left side not being pure (D-1401, D-2176).
        assert_eq!(titles(cx, cursor(&text, "let four =", "|>", 0)), none);
        let five = cursor(&text, "let five =", "|>", 0);
        assert_eq!(titles(cx, five), calls);
        let out = rewritten(cx, five, "Rewrite as calls", five);
        assert!(out.contains("let five = add(x(), 2)\n"), "{out}");
        // `a |> (adder(1))`: a pure left side.
        let six = cursor(&text, "let six =", "|>", 0);
        let out = rewritten(cx, six, "Rewrite as calls", six);
        assert!(out.contains("let six = (adder(1))(a)\n"), "{out}");
        // `x() |> (adder(1))`: neither side pure.
        assert_eq!(titles(cx, cursor(&text, "let seven =", "|>", 0)), none);
        // `a |> mk(1)(_, 2)`: a first hole on a callee that is not a path,
        // with a pure left side, so nothing moves (D-498, D-2176).
        let twelve = cursor(&text, "let twelve =", "|>", 0);
        assert_eq!(titles(cx, twelve), calls);
        let out = rewritten(cx, twelve, "Rewrite as calls", twelve);
        assert!(out.contains("let twelve = mk(1)(a, 2)\n"), "{out}");
        // `x() |> (add)(_, 2)`: a first hole on a pure callee that is not a
        // path, with a left side that is not pure: nothing moves past an
        // effect, so it is offered (D-498, D-2176).
        let thirteen = cursor(&text, "let thirteen =", "|>", 0);
        assert_eq!(titles(cx, thirteen), calls);
        let out = rewritten(cx, thirteen, "Rewrite as calls", thirteen);
        assert!(out.contains("let thirteen = (add)(x(), 2)\n"), "{out}");
    });
}

/// D-2162: stage to call on `a |> g |> f |> h` writes `f(g(a)) |> h` on `f`
/// and `g(a) |> f |> h` on `g`; on `h`, the last stage, only pipeline
/// to calls is listed, which writes `h(f(g(a)))`.
#[test]
fn stage_to_call_rows() {
    let text = source(PIPES);
    case("pipe_stage", &[("main.cheby", &text)]).with(&[], |cx| {
        let on_f = cursor(&text, "let one =", "|> f", 3);
        assert_eq!(
            listed(cx, on_f),
            [
                (
                    "Rewrite as a call".to_owned(),
                    RefactorOp::StageToCall { stage: 1 },
                    false
                ),
                (
                    "Rewrite as calls".to_owned(),
                    RefactorOp::PipelineToCalls,
                    false
                ),
            ]
        );
        let out = rewritten(cx, on_f, "Rewrite as a call", on_f);
        assert!(out.contains("let one = f(g(a))\n    |> h\n"), "{out}");
        let on_g = cursor(&text, "let one =", "|> g", 0);
        let out = rewritten(cx, on_g, "Rewrite as a call", on_g);
        assert!(
            out.contains("let one = g(a)\n    |> f\n    |> h\n"),
            "{out}"
        );
        let on_h = cursor(&text, "let one =", "|> h", 3);
        assert_eq!(titles(cx, on_h), ["Rewrite as calls"]);
        let out = rewritten(cx, on_h, "Rewrite as calls", on_h);
        assert!(out.contains("let one = h(f(g(a)))\n"), "{out}");
    });
}

/// L-4: stage to call listed on `g` and resolved with another range
/// writes `g(a) |> f |> h`: the stage is in the id. A stage past the
/// last, and the last stage, are refused on resolve (D-2162).
#[test]
fn stage_selected() {
    let text = source(PIPES);
    case("pipe_stage_selected", &[("main.cheby", &text)]).with(&[], |cx| {
        let on_g = cursor(&text, "let one =", "|> g", 0);
        let out = rewritten(cx, on_g, "Rewrite as a call", TextRange::empty(0));
        assert!(
            out.contains("let one = g(a)\n    |> f\n    |> h\n"),
            "{out}"
        );
        let at = point(&text, "let one =", "a\n", 0);
        for stage in [2, 3] {
            let id = ActionId::Refactor {
                op: RefactorOp::StageToCall { stage },
                at,
            };
            assert_eq!(
                resolve_checked(cx, on_g, &id),
                Err(Refusal("the rewrite is no longer offered here".to_owned())),
                "{stage}"
            );
        }
        // A call op at a pipe, and a pipe op at a call, are gone.
        let call = point(&text, "let two =", "add(", 0);
        for (op, at) in [
            (RefactorOp::CallToPipe { arg: 0 }, at),
            (RefactorOp::PipelineToCalls, call),
        ] {
            let id = ActionId::Refactor { op, at };
            assert!(resolve_checked(cx, on_g, &id).is_err(), "{op:?}");
        }
    });
}

/// L-10: stage to call on `f`, then calls to pipeline at the call it
/// wrote, gives the pipeline back.
#[test]
fn stage_round_trip() {
    let text = source(PIPES);
    let called = rewritten_in(
        "pipe_stage_trip",
        &text,
        "let one =",
        "|> f",
        "Rewrite as a call",
    );
    let called = formatted(&called);
    assert!(called.contains("let one = f(g(a))\n    |> h\n"), "{called}");
    let back = rewritten_in(
        "pipe_stage_back",
        &called,
        "let one =",
        "f(g",
        "Rewrite as a pipeline",
    );
    assert_eq!(formatted(&back), text);
}

/// D-2161: pipeline to calls is not offered where it writes a W0015:
/// four functions, and `k(…)` around three, where the statement holds
/// four levels; `Ok(…)` around three adds none (R-26).
#[test]
fn pipeline_to_calls_w0015() {
    let text = source(PIPES);
    case("pipe_w0015_calls", &[("main.cheby", &text)]).with(&[], |cx| {
        let calls = |anchor: &str, needle: &str| {
            titles(cx, cursor(&text, anchor, needle, 0)).contains(&"Rewrite as calls".to_owned())
        };
        assert!(!calls("let eight =", "|> k"));
        assert!(!calls("let nine =", "|> h"));
        assert!(calls("Ok(", "|> h"));
    });
}

/// D-2161 with D-2162 (L-5): on `a |> f |> g |> h |> k |> m`, stage to call
/// is not offered on `k`, the fourth stage, and is on `h`; inside `k(…)`
/// it is not offered on `h` and is on `g`.
#[test]
fn stage_to_call_w0015() {
    let text = source(PIPES);
    case("pipe_w0015_stage", &[("main.cheby", &text)]).with(&[], |cx| {
        let call = |anchor: &str, needle: &str| {
            titles(cx, cursor(&text, anchor, needle, 0)).contains(&"Rewrite as a call".to_owned())
        };
        assert!(!call("let ten =", "|> k"));
        assert!(call("let ten =", "|> h"));
        assert!(!call("let eleven =", "|> h"));
        assert!(call("let eleven =", "|> g"));
        let out = rewritten(
            cx,
            cursor(&text, "let eleven =", "|> g", 0),
            "Rewrite as a call",
            TextRange::empty(0),
        );
        assert!(
            out.contains("let eleven = k(\n    g(f(a))\n    |> h\n"),
            "{out}"
        );
    });
}

/// P-11: for each W0015 case of stage to call and pipeline to calls,
/// listing's statement check agrees with the whole rewritten file's, as
/// resolve checks it.
#[test]
fn w0015_listing_matches_resolve() {
    let text = source(PIPES);
    case("pipe_w0015_agree", &[("main.cheby", &text)]).with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let mut seen = Vec::new();
        for anchor in [
            "let one =",
            "let eight =",
            "let nine =",
            "let ten =",
            "let eleven =",
            "Ok(",
        ] {
            let top = tree
                .root()
                .descendants()
                .filter(|node| super::super::is_pipe(*node))
                .find(|node| node.text_range().start() > point(&text, anchor, "", 0))
                .map(super::outermost)
                .unwrap();
            let line = pipeline(top).unwrap();
            let pure = super::Pure::at(&rcx, top);
            for upto in 0..line.stages.len() {
                let Some(r) = to_calls(&pure, &line, upto) else {
                    continue;
                };
                let listing = Statement::of(tree, top).is_none_or(|s| s.nests_deeper(tree, &r));
                let out = crate::features::ide::rewrite::render(cx.text, tree, &r).text;
                let edits = [(r.range, out)];
                let whole = crate::features::ide::rewrite::adds_nested_calls(tree, cx.text, &edits);
                assert_eq!(listing, whole, "{anchor} up to stage {upto}");
                seen.push(listing);
            }
        }
        // Both answers occur.
        assert!(seen.contains(&true) && seen.contains(&false), "{seen:?}");
    });
}

/// The comment rules (D-1401, R-2): a comment after the last argument's
/// comma moves with it, followed by a line break; one after `(` before
/// the first argument, one before a `|>`, and one between two stages
/// turned into calls make the offer `disabled`; one inside an argument is
/// kept.
#[test]
fn comment_gaps() {
    let text = source(COMMENTS);
    case("pipe_comments", &[("main.cheby", &text)]).with(&[], |cx| {
        let pipe = |anchor: &str, needle: &str| {
            listed(cx, cursor(&text, anchor, needle, 0))
                .into_iter()
                .map(|(title, _, disabled)| (title, disabled))
                .collect::<Vec<_>>()
        };
        let offered = |title: &str| vec![(title.to_owned(), false)];
        let disabled = |title: &str| vec![(title.to_owned(), true)];
        assert_eq!(pipe("let one =", "f("), offered("Rewrite as a pipe"));
        let out = rewritten(
            cx,
            cursor(&text, "let one =", "f(", 0),
            "Rewrite as a pipe",
            TextRange::empty(0),
        );
        assert!(out.contains("let one = a // the input\n |> f\n"), "{out}");
        assert_eq!(pipe("let two =", "add("), disabled("Rewrite as a pipe"));
        assert_eq!(pipe("let three =", "add("), offered("Rewrite as a pipe"));
        let out = rewritten(
            cx,
            cursor(&text, "let three =", "add(", 0),
            "Rewrite as a pipe",
            TextRange::empty(0),
        );
        assert!(
            out.contains("let three = a // first\n |> add(_, b)\n"),
            "{out}"
        );
        assert_eq!(
            pipe("let four =", "|> g"),
            [
                ("Rewrite as a call".to_owned(), true),
                ("Rewrite as calls".to_owned(), true)
            ]
        );
        assert_eq!(
            pipe("let five =", "|> f"),
            [
                ("Rewrite as a call".to_owned(), true),
                ("Rewrite as calls".to_owned(), true)
            ]
        );
        // On `g`, the stage's own comment follows it, outside the call.
        assert_eq!(
            pipe("let five =", "|> g"),
            [
                ("Rewrite as a call".to_owned(), false),
                ("Rewrite as calls".to_owned(), true)
            ]
        );
        assert_eq!(
            pipe("let six =", "add("),
            [
                ("Rewrite as a pipe".to_owned(), false),
                ("Rewrite as a pipeline".to_owned(), true)
            ]
        );
        // A disabled offer's resolve refuses with the same reason.
        let id = id_of(
            cx,
            cursor(&text, "let two =", "add(", 0),
            "Rewrite as a pipe",
        );
        assert_eq!(
            resolve_checked(cx, TextRange::empty(0), &id),
            Err(Refusal("this would drop a comment".to_owned()))
        );
    });
}

/// P-13: in a CRLF file, a kept argument that is a string over lines is
/// written byte for byte, its CRLF line break included, so its value does
/// not change (D-114, D-431); the frame's `line_breaks` then writes the
/// written line breaks as CRLF.
#[test]
fn pipe_keeps_a_crlf_string() {
    let text = format!(
        "{}\r\nfn shout(s: String) -> String {{\r\n  s\r\n}}\r\n\r\nfn main() {{\r\n  let s = shout(\"one\r\ntwo\")\r\n  assert s == \"one\\ntwo\"\r\n}}\r\n",
        PRELUDE.replace('\n', "\r\n")
    );
    let out = rewritten_in("pipe_crlf", &text, "let s =", "shout(", "Rewrite as a pipe");
    assert!(
        out.contains("let s = \"one\r\ntwo\" |> shout\r\n"),
        "{out:?}"
    );
}

/// `frame_std_document` (R-20) as a unit test, since no golden can open a
/// std document (G2-W12-B1): in the std base's snapshot, which a request on
/// an opened std document reads (A §6.3), `std::list` is not the
/// session's own, so it gets no refactor at any call's start, though a
/// package file would get call to pipe at most of them.
#[test]
fn std_document_has_no_refactor() {
    let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
    let analyzed = Analyzed::new(Arc::clone(base.snapshot()));
    let snapshot = &*analyzed.snapshot;
    let view = snapshot
        .all_modules()
        .find(|view| {
            view.path()
                .is_some_and(|path| path.to_string() == "std::list")
        })
        .expect("std::list is loaded");
    assert!(!view.is_own());
    let tree = view.tree().expect("std::list is parsed");
    let source = snapshot
        .source(view.file().expect("a file"))
        .expect("its source");
    let std = StdService::none();
    let cancel = CancelToken::new();
    let cx = FixCx {
        analyzed: &analyzed,
        view,
        report: None,
        substituted: false,
        context: &[],
        text: source.text(),
        std: &std,
        resolve_edits: true,
        disabled_support: true,
        cancel: &cancel,
    };
    let starts: Vec<TextSize> = tree
        .root()
        .descendants()
        .filter(|node| node.kind() == cheby_syntax::SyntaxKind::CALL_EXPR)
        .map(|node| node.text_range().start())
        .collect();
    assert!(starts.len() > 10, "{}", starts.len());
    for start in starts {
        let listed = provide(&cx, TextRange::empty(start), &[]);
        assert!(listed.is_empty(), "offered at {start:?}");
    }
}

/// `frame_no_resolve_client` (G2-Q8, D-2156) as a unit test, since the
/// harness has no client that lists code actions but cannot resolve their
/// `edit`: the call that gets "Rewrite as a pipe" for a client that
/// resolves gets nothing for one that does not.
#[test]
fn no_resolve_client_gets_no_refactor() {
    let text = source(CALLS);
    case("pipe_no_resolve", &[("main.cheby", &text)]).with(&[], |cx| {
        let at = cursor(&text, "let one =", "f(", 0);
        assert_eq!(titles(cx, at), ["Rewrite as a pipe"]);
        let plain = FixCx {
            resolve_edits: false,
            ..*cx
        };
        assert_eq!(titles(&plain, at), Vec::<String>::new());
    });
}

/// A pipeline and its `case` statement: `count` arms after the one that
/// holds `a |> f |> g`.
fn arms(count: usize) -> String {
    let mut rest = String::new();
    for n in 1..=count {
        writeln!(rest, "    {n} => {n}").unwrap();
    }
    format!(
        "fn arms(a: Int) -> Int {{\n  case a {{\n    0 => a\n      |> f\n      |> g\n{rest}    _ => 0\n  }}\n}}\n"
    )
}

/// D-2161's listing check parses a statement only up to
/// `ESCAPE_UNIT_LIMIT` bytes (G2 plan §1.8, D-1742): a pipeline in an arm
/// of a `case` longer than that gets neither stage to call nor pipeline to
/// calls, while the same pipeline in a short `case` gets both.
#[test]
fn statement_over_the_limit_gets_no_pipe_to_call() {
    let limit = ESCAPE_UNIT_LIMIT;
    for (count, listed_there) in [(4, true), (100, false)] {
        let body = arms(count);
        assert_eq!(body.len() > limit, !listed_there, "{} bytes", body.len());
        let text = source(&body);
        assert_eq!(formatted(&text), text);
        let at = cursor(&text, "0 => a", "|> f", 0);
        let name = format!("pipe_limit_{count}");
        let got = case(&name, &[("main.cheby", &text)]).with(&[], |cx| titles(cx, at));
        let want: Vec<String> = if listed_there {
            vec![
                "Rewrite as a call".to_owned(),
                "Rewrite as calls".to_owned(),
            ]
        } else {
            Vec::new()
        };
        assert_eq!(got, want, "{count} arms");
    }
}

/// R-2 in a file not in `cheby fmt`'s form, which would add the comma: a
/// comment that follows the last argument with no comma between moves
/// with it, and a line break follows it, so the `|>` stays code.
#[test]
fn comment_after_an_argument_with_no_comma() {
    let body = "fn nocomma(a: Int) -> Int {
  let one = f(
    a // the input
  )
  one
}
";
    let text = source(body);
    assert_ne!(formatted(&text), text, "the fixture has no comma");
    case("pipe_no_comma", &[("main.cheby", &text)]).with(&[], |cx| {
        let at = cursor(&text, "let one =", "f(", 0);
        assert_eq!(
            listed(cx, at),
            [(
                "Rewrite as a pipe".to_owned(),
                RefactorOp::CallToPipe { arg: 0 },
                false
            )]
        );
        let out = rewritten(cx, at, "Rewrite as a pipe", at);
        assert!(out.contains("let one = a // the input\n |> f\n"), "{out}");
    });
}

/// G2 plan §1.6: call to pipe of an argument the call does not have is a
/// `Refusal`, though the first argument resolves.
#[test]
fn call_to_pipe_past_the_last_argument() {
    let text = source(CALLS);
    case("pipe_past_last", &[("main.cheby", &text)]).with(&[], |cx| {
        let at = point(&text, "let one =", "f(a)", 0);
        let id = |arg| ActionId::Refactor {
            op: RefactorOp::CallToPipe { arg },
            at,
        };
        assert!(resolve_checked(cx, TextRange::empty(at), &id(0)).is_ok());
        for arg in [1, u32::MAX] {
            assert_eq!(
                resolve_checked(cx, TextRange::empty(at), &id(arg)),
                Err(Refusal("the rewrite is no longer offered here".to_owned())),
                "{arg}"
            );
        }
    });
}

/// A stage with two holes, `a |> add(_, _)` (E0026), is no call: the
/// writer turns it into nothing, while `a |> add(_, 1)` beside it is a
/// call. E0026 breaks the module, so listing offers neither.
#[test]
fn two_holes_make_no_call() {
    let body = "fn holes(a: Int) -> Int {
  let one = a
    |> add(_, _)
  let two = a
    |> add(_, 1)
  one + two
}
";
    let text = source(body);
    assert_eq!(formatted(&text), text);
    case("pipe_two_holes", &[("main.cheby", &text)]).with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let writes = |anchor: &str| {
            let start = point(&text, anchor, "a\n", 0);
            let top = tree
                .root()
                .descendants()
                .find(|node| super::super::is_pipe(*node) && node.text_range().start() == start)
                .map(super::outermost)
                .unwrap();
            let line = pipeline(top).unwrap();
            to_calls(&super::Pure::at(&rcx, top), &line, 0).is_some()
        };
        assert!(!writes("let one ="));
        assert!(writes("let two ="));
        let at = cursor(&text, "let two =", "|>", 0);
        assert_eq!(titles(cx, at), Vec::<String>::new());
    });
}

/// A package whose constant `colour` is a key, whose call must be the
/// constant's whole initializer (E0080), and `plain`, which has no such
/// callee.
const INITIALIZER: &str = "//! Keys, which must be a constant's whole initializer.

import std::context

const colour: context::Key<String> = context::key(pad(pad(\"grey\")))

const plain: String = pad(pad(\"grey\"))

fn pad(s: String) -> String {
  \" {s} \"
}

fn main() {
  assert plain == \"  grey  \"
  assert context::get(colour) == \"  grey  \"
}
";

/// D-2174: a call whose callee has `@std_initializer` gets neither call to
/// pipe nor calls to pipeline, at listing or on resolve, while the call
/// inside it, and the same calls in a constant with another callee, get
/// both (D-2158).
#[test]
fn std_initializer_callee_gets_no_pipe() {
    let text = INITIALIZER;
    assert_eq!(formatted(text), text);
    let both = ["Rewrite as a pipe", "Rewrite as a pipeline"];
    case("pipe_std_initializer", &[("main.cheby", text)]).with(&[], |cx| {
        let key = point(text, "const colour", "context::key(", 0);
        assert_eq!(titles(cx, TextRange::empty(key)), Vec::<String>::new());
        for op in [
            RefactorOp::CallToPipe { arg: 0 },
            RefactorOp::CallsToPipeline,
        ] {
            assert_eq!(
                resolve_checked(
                    cx,
                    TextRange::empty(key),
                    &ActionId::Refactor { op, at: key }
                ),
                Err(Refusal("the rewrite is no longer offered here".to_owned())),
                "{op:?}"
            );
        }
        let inner = cursor(text, "const colour", "pad(pad", 1);
        assert_eq!(titles(cx, inner), both);
        let plain = cursor(text, "const plain", "pad(pad", 1);
        assert_eq!(titles(cx, plain), both);
    });
}

/// A pipeline that is the right side of a `use`, which calls what the pipe
/// gives with the callback.
const USE_RHS: &str = "//! Pipes after a use's arrow.

import std::list

fn each_of(xs: List<Int>) -> fn(fn(Int) -> Nil) -> Nil {
  fn(f) { list::each(xs, f) }
}

fn rows(xs: List<Int>) -> List<Int> {
  xs
}

fn walk(xs: List<Int>) {
  use x <- xs
    |> rows
    |> each_of
  assert x > 0
}

fn main() {
  walk([1, 2])
}
";

/// D-2175: no pipeline to calls where the outermost pipe is a `use`'s right
/// side, at listing or on resolve, since a call after `<-` would take the
/// callback as its last argument (spec §5.10); stage to call on the first
/// stage stays, and leaves a pipe after `<-`.
#[test]
fn use_rhs_gets_no_pipeline_to_calls() {
    let text = USE_RHS;
    assert_eq!(formatted(text), text);
    case("pipe_use_rhs_calls", &[("main.cheby", text)]).with(&[], |cx| {
        let last = cursor(text, "use x", "|> each_of", 0);
        assert_eq!(titles(cx, last), Vec::<String>::new());
        let first = cursor(text, "use x", "|> rows", 0);
        assert_eq!(titles(cx, first), ["Rewrite as a call"]);
        let top = point(text, "use x", "xs\n", 0);
        let id = ActionId::Refactor {
            op: RefactorOp::PipelineToCalls,
            at: top,
        };
        assert_eq!(
            resolve_checked(cx, last, &id),
            Err(Refusal("the rewrite is no longer offered here".to_owned()))
        );
        let out = rewritten(cx, first, "Rewrite as a call", first);
        assert!(out.contains("use x <- rows(xs)\n    |> each_of\n"), "{out}");
    });
}
