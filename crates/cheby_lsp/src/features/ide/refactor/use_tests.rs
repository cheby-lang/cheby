//! Tests of `use_` (G2 plan §4.3 C): "Rewrite with a callback" and
//! "Rewrite with `use`" (spec §5.10, D-2157, D-2159), their places, their
//! refusals and their comment gaps (D-1401), and round trips after
//! `cheby fmt`. Front end only, so they run on Windows too (D-1516).

use cheby_driver::analysis::{TextRange, TextSize};
use cheby_syntax::SyntaxKind as K;

use super::{TO_CALLBACK, TO_USE, offers, write};
use crate::features::ide::Refusal;
use crate::features::ide::actions::{ActionId, FixCx};
use crate::features::ide::habits::tests::case;
use crate::features::ide::refactor::{RefactorCx, RefactorOp, candidates, resolve_checked};
use crate::features::ide::rewrite::{DROPS_A_COMMENT, applied};

/// The offset of the first `needle` in `text`.
fn offset(text: &str, needle: &str) -> TextSize {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} in the text"));
    TextSize::try_from(at).unwrap()
}

/// The titles offered at the start of `needle`, each with whether it is
/// disabled, and the offset each is offered at.
fn offered(cx: &FixCx<'_>, needle: &str) -> Vec<(String, bool, TextSize)> {
    let tree = cx.view.tree().unwrap();
    let at = candidates(tree, TextRange::empty(offset(cx.text, needle)));
    let rcx = RefactorCx { fix: cx, tree };
    offers(&rcx, &at)
        .into_iter()
        .map(|offer| (offer.title, offer.drops_comment, offer.at))
        .collect()
}

/// The text after `op` at the construct that starts at `needle`,
/// resolved as the frame resolves it (G2 plan §1.6), before formatting.
fn raw(cx: &FixCx<'_>, op: RefactorOp, needle: &str) -> Result<String, Refusal> {
    raw_at(cx, op, offset(cx.text, needle))
}

/// [`raw`] at the construct that starts at `at`.
fn raw_at(cx: &FixCx<'_>, op: RefactorOp, at: TextSize) -> Result<String, Refusal> {
    let id = ActionId::Refactor { op, at };
    let resolved = resolve_checked(cx, TextRange::empty(0), &id)?;
    let edits: Vec<(TextRange, String)> = resolved
        .edits
        .into_iter()
        .map(|edit| (edit.range, edit.replacement))
        .collect();
    Ok(applied(cx.text, &edits).expect("edits inside the text"))
}

/// [`raw`]'s text after `cheby fmt`.
fn formatted(cx: &FixCx<'_>, op: RefactorOp, needle: &str) -> Result<String, Refusal> {
    raw(cx, op, needle).map(|text| fmt(&text))
}

/// `text` in `cheby fmt`'s form.
fn fmt(text: &str) -> String {
    cheby_fmt::format_source(text, cheby_fmt::WIDTH).expect("the rewritten text formats")
}

/// `text` with the first `before` replaced by `after`.
fn with(text: &str, before: &str, after: &str) -> String {
    assert!(text.contains(before), "{before:?} in the text");
    text.replacen(before, after, 1)
}

const USES: &str = "//! `use` statements to rewrite with a callback.

import std::list
import std::result

fn with_x(f: fn(Int) -> Int) -> Int {
  f(1)
}

fn defer(done: fn() -> Nil, body: fn() -> Int) -> Int {
  let n = body()
  done()
  n
}

fn cleanup() -> Nil {
  Nil
}

fn call(r: Result<Int, String>) -> Result<Int, String> {
  use n <- result::try(r) // the value
  let m = n + 1
  Ok(m)
}

fn path() -> Int {
  use x <- with_x
  x + 1
}

fn no_binder() -> Int {
  use <- defer(cleanup)
  2
}

fn empty_rest(xs: List<Int>) -> Nil {
  use _ <- list::each(xs)
}

fn annotated(xs: List<Int>) -> List<Int> {
  use x: Int <- list::map(xs)
  x * 2
}

fn pair(r: Result<(Int, Int), String>) -> Result<Int, String> {
  use (a, b) <- result::try(r)
  // the sum
  Ok(a + b)
}
";

/// The rows of X §6.7 for `use` to callback: a call, a path, no binder,
/// no rest, an annotation, a pattern; a comment at the end of the `use`
/// line opens the closure's body, one in the rest stays.
const USE_ROWS: [(&str, &str); 6] = [
    (
        "use n <- result::try(r) // the value\n  let m = n + 1\n  Ok(m)\n",
        "result::try(r, fn(n) { // the value\n    let m = n + 1\n    Ok(m)\n  })\n",
    ),
    ("use x <- with_x\n  x + 1\n", "with_x(fn(x) { x + 1 })\n"),
    (
        "use <- defer(cleanup)\n  2\n",
        "defer(cleanup, fn() { 2 })\n",
    ),
    ("use _ <- list::each(xs)\n", "list::each(xs, fn(_) {})\n"),
    (
        "use x: Int <- list::map(xs)\n  x * 2\n",
        "list::map(xs, fn(x: Int) { x * 2 })\n",
    ),
    (
        "use (a, b) <- result::try(r)\n  // the sum\n  Ok(a + b)\n",
        "result::try(r, fn((a, b)) {\n    // the sum\n    Ok(a + b)\n  })\n",
    ),
];

/// `use p1, p2 <- f(a)` and its rest become `f(a, fn(p1, p2) {` rest
/// `})` (spec §5.10), offered on the `use` at its start.
#[test]
fn use_to_callback_rows() {
    let case = case("refactor_use_rows", &[("main.cheby", USES)]);
    case.with(&[], |cx| {
        for (before, after) in USE_ROWS {
            let at = offset(USES, before);
            assert_eq!(
                offered(cx, before),
                [(TO_CALLBACK.to_owned(), false, at)],
                "{before:?}"
            );
            assert_eq!(
                formatted(cx, RefactorOp::UseToCallback, before),
                Ok(with(USES, before, after)),
                "{before:?}"
            );
        }
    });
}

const CALLBACKS: &str = "//! Calls with a callback to rewrite with `use`.

import std::list
import std::result

fn with_x(f: fn(Int) -> Int) -> Int {
  f(1)
}

fn defer(done: fn() -> Nil, body: fn() -> Int) -> Int {
  let n = body()
  done()
  n
}

fn cleanup() -> Nil {
  Nil
}

fn call(r: Result<Int, String>) -> Result<Int, String> {
  result::try(r, fn(n) {
    let m = n + 1
    Ok(m)
  })
}

fn only() -> Int {
  with_x(fn(x) { x + 1 })
}

fn no_param() -> Int {
  defer(cleanup, fn() { 2 })
}

fn empty_body(xs: List<Int>) -> Nil {
  list::each(xs, fn(_) {})
}

fn annotated(xs: List<Int>) -> List<Int> {
  list::map(xs, fn(x: Int) { x * 2 })
}

fn first_comment(r: Result<Int, String>) -> Result<Int, String> {
  result::try(r, fn(n) { // the value
    Ok(n)
  })
}

fn last_comment(r: Result<Int, String>) -> Result<Int, String> {
  result::try(r, fn(n) {
    Ok(n)
    // after the value
  })
}
";

/// The rows of X §6.7 for callback to `use`: other arguments, a closure
/// alone, no parameter, an empty body, an annotation, a comment on the
/// `{` line, which ends the `use` line, and one after the last statement.
const CALLBACK_ROWS: [(&str, &str); 7] = [
    (
        "result::try(r, fn(n) {\n    let m = n + 1\n    Ok(m)\n  })\n",
        "use n <- result::try(r)\n  let m = n + 1\n  Ok(m)\n",
    ),
    ("with_x(fn(x) { x + 1 })\n", "use x <- with_x\n  x + 1\n"),
    (
        "defer(cleanup, fn() { 2 })\n",
        "use <- defer(cleanup)\n  2\n",
    ),
    ("list::each(xs, fn(_) {})\n", "use _ <- list::each(xs)\n"),
    (
        "list::map(xs, fn(x: Int) { x * 2 })\n",
        "use x: Int <- list::map(xs)\n  x * 2\n",
    ),
    (
        "result::try(r, fn(n) { // the value\n    Ok(n)\n  })\n",
        "use n <- result::try(r) // the value\n  Ok(n)\n",
    ),
    (
        "result::try(r, fn(n) {\n    Ok(n)\n    // after the value\n  })\n",
        "use n <- result::try(r)\n  Ok(n)\n  // after the value\n",
    ),
];

/// A call whose last argument is a closure, the last statement of its
/// block, becomes `use p <- f(a)` and the closure's statements, `use p <-
/// f` when the closure was the only argument (D-2176).
#[test]
fn callback_to_use_rows() {
    let case = case("refactor_callback_rows", &[("main.cheby", CALLBACKS)]);
    case.with(&[], |cx| {
        for (before, after) in CALLBACK_ROWS {
            let at = offset(CALLBACKS, before);
            assert_eq!(
                offered(cx, before),
                [(TO_USE.to_owned(), false, at)],
                "{before:?}"
            );
            assert_eq!(
                formatted(cx, RefactorOp::CallbackToUse, before),
                Ok(with(CALLBACKS, before, after)),
                "{before:?}"
            );
        }
    });
}

/// Each rewrite, then the other at the start of what it wrote, gives the
/// text back after `cheby fmt` (G2 plan §4.3 C): the two are each other's
/// reverse (L-10).
#[test]
fn round_trips() {
    for (n, (text, rows, op, back)) in [
        (
            USES,
            USE_ROWS.as_slice(),
            RefactorOp::UseToCallback,
            RefactorOp::CallbackToUse,
        ),
        (
            CALLBACKS,
            CALLBACK_ROWS.as_slice(),
            RefactorOp::CallbackToUse,
            RefactorOp::UseToCallback,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        for (m, (before, _)) in rows.iter().enumerate() {
            let start = offset(text, before);
            let there = case(
                &format!("refactor_use_trip_{n}_{m}"),
                &[("main.cheby", text)],
            )
            .with(&[], |cx| raw_at(cx, op, start).map(|raw| fmt(&raw)))
            .unwrap();
            // The prefix is in `cheby fmt`'s form, so the written
            // construct starts where the old one did.
            let again = case(
                &format!("refactor_use_back_{n}_{m}"),
                &[("main.cheby", &there)],
            )
            .with(&[], |cx| raw_at(cx, back, start).map(|raw| fmt(&raw)))
            .unwrap();
            assert_eq!(again, text, "{before:?} by way of {there}");
        }
    }
}

const NOT_OFFERED: &str = "//! Places where neither rewrite is offered.

import std::list
import std::result

type Runner {
  Runner { run: fn(fn(Int) -> Int) -> Int },
}

fn with_x(f: fn(Int) -> Int) -> Int {
  f(1)
}

fn apply(f: fn(Int) -> Int, n: Int) -> Int {
  f(n)
}

fn make() -> fn(fn(Int) -> Int) -> Int {
  with_x
}

fn annotated(r: Result<Int, String>) -> Result<Int, String> {
  result::try(r, fn(n) -> Result<Int, String> { Ok(n) })
}

fn in_let() -> Int {
  let y = with_x(fn(x) { x + 1 })
  y
}

fn not_last(xs: List<Int>) -> Int {
  list::each(xs, fn(_) { Nil })
  1
}

fn with_hole() -> fn(List<Int>) -> Int {
  list::fold(_, 0, fn(acc, x) { acc + x })
}

fn call_callee() -> Int {
  make()(fn(x) { x })
}

fn not_last_argument() -> Int {
  apply(fn(x) { x }, 1)
}

fn use_hole() -> Int {
  use x <- apply(_, 1)
  x
}

fn use_field(runner: Runner) -> Int {
  use x <- runner.run
  x
}

fn use_paren() -> Int {
  use x <- (with_x)
  x
}

fn use_pipe() -> Int {
  use x <- 1
    |> make_runner
  x
}

fn make_runner(n: Int) -> fn(fn(Int) -> Int) -> Int {
  fn(f) { f(n) }
}
";

/// The refusals (X §6.7, spec §5.10): a return annotation, which a `use`
/// has no place for; a call under a `let`, or not last in its block; a
/// `_` among the arguments; a closure alone after a callee that is a
/// call, which `use` would call with the callback; a closure that is not
/// the last argument; a `use` whose right side is a call with a `_`, a
/// field, a parenthesized value or a pipe (D-2176). Neither is offered,
/// and a resolve that names the construct anyway is refused.
#[test]
fn not_offered() {
    let gone = Err(Refusal("the rewrite is no longer offered here".to_owned()));
    let case = case("refactor_use_not_offered", &[("main.cheby", NOT_OFFERED)]);
    case.with(&[], |cx| {
        for (needle, op) in [
            ("result::try(r, fn(n) ->", RefactorOp::CallbackToUse),
            ("with_x(fn(x) { x + 1 })", RefactorOp::CallbackToUse),
            ("list::each(xs, fn(_) { Nil })", RefactorOp::CallbackToUse),
            ("list::fold(_, 0", RefactorOp::CallbackToUse),
            ("make()(fn(x) { x })", RefactorOp::CallbackToUse),
            ("apply(fn(x) { x }, 1)", RefactorOp::CallbackToUse),
            ("use x <- apply(_, 1)", RefactorOp::UseToCallback),
            ("use x <- runner.run", RefactorOp::UseToCallback),
            ("use x <- (with_x)", RefactorOp::UseToCallback),
            ("use x <- 1\n", RefactorOp::UseToCallback),
        ] {
            assert_eq!(offered(cx, needle), [], "{needle:?}");
            assert_eq!(raw(cx, op, needle), gone, "{needle:?}");
        }
        // The outer call of `make()(…)`, at its last `)`, is the
        // candidate there, and is not offered either.
        let tree = cx.view.tree().unwrap();
        let last = offset(cx.text, ")\n}\n\nfn not_last_argument");
        let at = candidates(tree, TextRange::empty(last));
        assert_eq!(
            at.call.map(|call| call.text().to_owned()),
            Some("make()(fn(x) { x })".to_owned())
        );
        let rcx = RefactorCx { fix: cx, tree };
        assert_eq!(offers(&rcx, &at), []);
    });
}

/// `write` writes only its own ops, and only at a construct it is offered
/// on.
#[test]
fn write_refuses_other_ops_and_nodes() {
    let gone = Err(Refusal("the rewrite is no longer offered here".to_owned()));
    let case = case("refactor_use_write", &[("main.cheby", USES)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let use_stmt = tree
            .root()
            .descendants()
            .find(|node| node.kind() == K::USE_STMT)
            .unwrap();
        let call = tree
            .root()
            .descendants()
            .find(|node| node.kind() == K::CALL_EXPR)
            .unwrap();
        assert!(write(&rcx, RefactorOp::UseToCallback, use_stmt).is_ok());
        assert_eq!(write(&rcx, RefactorOp::UseToCallback, call), gone);
        assert_eq!(write(&rcx, RefactorOp::CallbackToUse, use_stmt), gone);
        for op in [
            RefactorOp::CallToPipe { arg: 0 },
            RefactorOp::CallsToPipeline,
            RefactorOp::StageToCall { stage: 0 },
            RefactorOp::PipelineToCalls,
            RefactorOp::CaseToGuard,
            RefactorOp::GuardToCase,
            RefactorOp::CaseToSubjectless,
            RefactorOp::SubjectlessToCase,
        ] {
            assert_eq!(write(&rcx, op, use_stmt), gone, "{op:?}");
        }
    });
}

const GAPS: &str = "//! Comments in the gaps of a `use` and of a callback.

import std::result

fn pair(r: Result<(Int, Int), String>) -> Result<Int, String> {
  result::try(r, fn((a, b)) { Ok(a + b) })
}

fn two(f: fn(Int, Int) -> Int) -> Int {
  f(1, 2)
}

fn twice(a: Int, k: fn(Int) -> Int) -> Int {
  k(k(a))
}

fn between_binders() -> Int {
  use a, // the first
    b <- two
  a + b
}

fn after_arrow(r: Result<Int, String>) -> Result<Int, String> {
  use n <- // the call
    result::try(r)
  Ok(n)
}

fn in_argument(r: Result<Int, String>) -> Result<Int, String> {
  use n <- result::try(result::map(r, fn(m) {
    // one more
    m + 1
  }))
  Ok(n)
}

fn end_of_line(r: Result<Int, String>) -> Result<Int, String> {
  use n <- result::try(r) // the value
  Ok(n)
}

fn between_params() -> Int {
  two(fn(
    a, // the first
    b,
  ) {
    a + b
  })
}

fn after_brace() -> Int {
  two(fn(a, b) {
    // the sum
    a + b
  })
}

fn after_last() -> Int {
  two(fn(a, b) {
    a + b
    // the sum
  })
}

fn after_closure() -> Int {
  two(
    fn(a, b) { a + b },
    // after the callback
  )
}

fn before_brace() -> Int {
  twice(1, fn(x) // before the brace
    { x + 2 })
}

fn after_paren() -> Int {
  twice(
    // after the paren
    1,
    fn(x) { x + 2 },
  )
}

fn after_comma() -> Int {
  twice(
    1, // after the comma
    fn(x) { x + 2 },
  )
}

fn use_arguments() -> Int {
  use x <- twice(
    1, // inside the call
  )
  x + 1
}
";

/// The comment gaps (G2 plan §4.3 C): a comment after a binder's comma,
/// after `<-`, between the closure's parameters, between its `)` and its
/// `{`, after its `}` before the call's `)`, after the call's `(`, after
/// an argument's comma, or after an argument of a `use`'s call would be
/// lost, so the action is offered disabled, and its resolve is refused; one inside an argument, at the end of the `use`
/// line, after the closure's `{` or after its last statement moves with
/// its slice, and the resolve keeps it.
#[test]
fn comment_gaps() {
    let case = case("refactor_use_gaps", &[("main.cheby", GAPS)]);
    case.with(&[], |cx| {
        for (needle, title, op, drops) in [
            (
                "use a, // the first",
                TO_CALLBACK,
                RefactorOp::UseToCallback,
                true,
            ),
            (
                "use n <- // the call",
                TO_CALLBACK,
                RefactorOp::UseToCallback,
                true,
            ),
            (
                "use n <- result::try(result::map",
                TO_CALLBACK,
                RefactorOp::UseToCallback,
                false,
            ),
            (
                "use n <- result::try(r) // the value",
                TO_CALLBACK,
                RefactorOp::UseToCallback,
                false,
            ),
            ("two(fn(\n", TO_USE, RefactorOp::CallbackToUse, true),
            (
                "two(fn(a, b) {\n    // the sum",
                TO_USE,
                RefactorOp::CallbackToUse,
                false,
            ),
            (
                "two(fn(a, b) {\n    a + b\n    // the sum",
                TO_USE,
                RefactorOp::CallbackToUse,
                false,
            ),
            ("two(\n", TO_USE, RefactorOp::CallbackToUse, true),
            (
                "twice(1, fn(x) // before the brace",
                TO_USE,
                RefactorOp::CallbackToUse,
                true,
            ),
            (
                "twice(\n    // after the paren",
                TO_USE,
                RefactorOp::CallbackToUse,
                true,
            ),
            (
                "twice(\n    1, // after the comma",
                TO_USE,
                RefactorOp::CallbackToUse,
                true,
            ),
            (
                "use x <- twice(\n    1, // inside the call",
                TO_CALLBACK,
                RefactorOp::UseToCallback,
                true,
            ),
        ] {
            let at = offset(GAPS, needle);
            assert_eq!(
                offered(cx, needle),
                [(title.to_owned(), drops, at)],
                "{needle:?}"
            );
            let resolved = raw(cx, op, needle);
            if drops {
                assert_eq!(
                    resolved,
                    Err(Refusal(DROPS_A_COMMENT.to_owned())),
                    "{needle:?}"
                );
            } else {
                let mut before = comments(GAPS);
                let mut after = comments(&resolved.unwrap());
                before.sort_unstable();
                after.sort_unstable();
                assert_eq!(before, after, "{needle:?}");
            }
        }
    });
}

/// The comment lines of `text`, trimmed.
fn comments(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let at = line.find("//")?;
            line.get(at..).map(|comment| comment.trim().to_owned())
        })
        .collect()
}

const STRINGS: &str = "//! Multi-line strings that move with a block.

import std::io

fn print(f: fn(String) -> Nil) -> Nil {
  f(\"x\")
}

fn rest() -> Nil {
  use x <- print
  let text = \"first {x}
  second
third\"
  io::println(text)
}

fn body() -> Nil {
  print(fn(x) {
    let text = \"first {x}
    second
third\"
    io::println(text)
  })
}
";

/// R-1: a string over lines moves byte for byte, in the raw edits and
/// after formatting, whichever way the block moves.
#[test]
fn multi_line_strings_move_whole() {
    let case = case("refactor_use_strings", &[("main.cheby", STRINGS)]);
    case.with(&[], |cx| {
        for (needle, op, string) in [
            (
                "use x <- print",
                RefactorOp::UseToCallback,
                "\"first {x}\n  second\nthird\"",
            ),
            (
                "print(fn(x)",
                RefactorOp::CallbackToUse,
                "\"first {x}\n    second\nthird\"",
            ),
        ] {
            let raw = raw(cx, op, needle).unwrap();
            assert!(raw.contains(string), "{needle:?}: {raw}");
            assert!(fmt(&raw).contains(string), "{needle:?}");
        }
    });
}

/// P-13: in a CRLF file the kept slices keep their `\\r\\n`, the written
/// pieces write `\\n`, which the frame's `line_breaks` turns into `\\r\\n`,
/// and the code is that of the same rewrite with `\\n` line ends.
#[test]
fn crlf_lines() {
    let lf = USES;
    let crlf = lf.replace('\n', "\r\n");
    let needle = "use n <- result::try(r)";
    let from_lf = case("refactor_use_lf", &[("main.cheby", lf)])
        .with(&[], |cx| raw(cx, RefactorOp::UseToCallback, needle))
        .unwrap();
    let from_crlf = case("refactor_use_crlf", &[("main.cheby", &crlf)])
        .with(&[], |cx| raw(cx, RefactorOp::UseToCallback, needle))
        .unwrap();
    assert!(from_crlf.contains("fn(n) { // the value\r\n  let m = n + 1\r\n  Ok(m)\n  })"));
    assert_eq!(from_crlf.replace("\r\n", "\n"), from_lf);
}

/// P-13 the other way: "Rewrite with `use`" in a CRLF file keeps the
/// body's `\r\n`, and the `\n` it writes when the body starts on the
/// `{` line is the frame's to turn into `\r\n`, so the code is that of
/// the same rewrite with `\n` line ends.
#[test]
fn crlf_lines_to_use() {
    let lf = CALLBACKS;
    let crlf = lf.replace('\n', "\r\n");
    for (needle, kept) in [
        ("with_x(fn(x) { x + 1 })", None),
        (
            "result::try(r, fn(n) {\n",
            Some("result::try(r)\r\n    let m = n + 1\r\n    Ok(m)"),
        ),
    ] {
        let from_lf = case("refactor_use_back_lf", &[("main.cheby", lf)])
            .with(&[], |cx| raw(cx, RefactorOp::CallbackToUse, needle))
            .unwrap();
        let crlf_needle = needle.replace('\n', "\r\n");
        let from_crlf = case("refactor_use_back_crlf", &[("main.cheby", &crlf)])
            .with(&[], |cx| raw(cx, RefactorOp::CallbackToUse, &crlf_needle))
            .unwrap();
        if let Some(kept) = kept {
            assert!(from_crlf.contains(kept), "{needle:?}: {from_crlf:?}");
        }
        assert_eq!(from_crlf.replace("\r\n", "\n"), from_lf, "{needle:?}");
    }
}

/// Parameters over lines (spec §2.8). Not in `cheby fmt`'s form on
/// purpose: the formatter never writes a line break inside a parameter.
const PARAMS: &str = "//! Closure parameters that break a line.

type Point {
  Point { x: Int, y: Int },
}

fn with_point(k: fn(Point) -> Int) -> Int {
  k(Point { x: 2, y: 5 })
}

fn with_pair(k: fn((Int, Int)) -> Int) -> Int {
  k((2, 3))
}

fn with_list(k: fn(List<Int>) -> Int) -> Int {
  k([1])
}

fn after_colon() -> Int {
  with_pair(fn(pair:
    (Int, Int)) {
    let (a, b) = pair
    a + b
  })
}

fn before_colon() -> Int {
  with_pair(fn(pair
    : (Int, Int)) {
    let (a, b) = pair
    a + b
  })
}

fn in_tuple() -> Int {
  with_pair(fn((a,
    b)) { a + b })
}

fn in_type() -> Int {
  with_list(fn(xs: List<
    Int,
  >) {
    list_head(xs)
  })
}

fn in_record() -> Int {
  with_point(fn(Point {
    x,
    y,
  }) { x + y })
}

fn list_head(xs: List<Int>) -> Int {
  case xs {
    [first, ..] => first
    [] => 0
  }
}
";

/// A line break in a parameter outside its own brackets would end a
/// `use` statement (spec §2.8), so "Rewrite with `use`" is not offered
/// there and a resolve is refused; one inside the parameter's own `(`,
/// `<` or `{` stays inside them, so the rewrite is offered and resolves.
#[test]
fn params_over_lines() {
    let gone = Err(Refusal("the rewrite is no longer offered here".to_owned()));
    let case = case("refactor_use_params", &[("main.cheby", PARAMS)]);
    case.with(&[], |cx| {
        for needle in ["with_pair(fn(pair:\n", "with_pair(fn(pair\n"] {
            assert_eq!(offered(cx, needle), [], "{needle:?}");
            assert_eq!(
                raw(cx, RefactorOp::CallbackToUse, needle),
                gone,
                "{needle:?}"
            );
        }
        for (needle, binder) in [
            ("with_pair(fn((a,\n", "use (a,\n    b) <- with_pair"),
            (
                "with_list(fn(xs: List<\n",
                "use xs: List<\n    Int,\n  > <- with_list",
            ),
            (
                "with_point(fn(Point {\n",
                "use Point {\n    x,\n    y,\n  } <- with_point",
            ),
        ] {
            let at = offset(PARAMS, needle);
            assert_eq!(
                offered(cx, needle),
                [(TO_USE.to_owned(), false, at)],
                "{needle:?}"
            );
            let raw = raw(cx, RefactorOp::CallbackToUse, needle).unwrap();
            assert!(raw.contains(binder), "{needle:?}: {raw}");
        }
    });
}
