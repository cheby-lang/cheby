//! Tests of `refactor::guard` (G2 plan §4.3 D): round trips after `cheby
//! fmt` for the pairs that are identities (D-2165), the disjointness test
//! (D-2164) and that overlapping arms never swap (P-5), the irrefutable
//! patterns (D-509), the gates of `case` to guard (D-1401, D-2163), the
//! refusals of guard to `case` (D-2165), the subjectless pair (D-2166), the
//! titles (D-2159) and the parentheses a reparse adds (R-16). Front end
//! only, so they run on Windows too (D-1516).

use std::sync::Arc;

use cheby_driver::analysis::{FileReport, PlainEdit, TextRange, TextSize};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxTree};

use super::{
    Piece, Plan, binds, cut, disjoint, from_subjectless, guard_plan, irrefutable, offers,
    result_arm, to_case, to_guard, to_subjectless, two_arms, write,
};
use crate::features::ide::actions::{ActionId, FixCx};
use crate::features::ide::habits::tests::case;
use crate::features::ide::refactor::{
    RefactorCx, RefactorOp, candidates, check_refactor, provide, resolve_checked,
};

/// The offset of `needle`, which occurs once in `text`.
fn offset(text: &str, needle: &str) -> TextSize {
    assert_eq!(text.matches(needle).count(), 1, "`{needle}` occurs once");
    TextSize::try_from(text.find(needle).unwrap()).unwrap()
}

/// The node of `kind` that starts at `needle`, the outermost.
fn node_at<'t>(tree: &'t SyntaxTree, text: &str, needle: &str, kind: K) -> SyntaxNode<'t> {
    let at = offset(text, needle);
    tree.root()
        .descendants()
        .find(|node| node.kind() == kind && node.text_range().start() == at)
        .unwrap_or_else(|| panic!("a {kind:?} at {needle:?}"))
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

/// `text` after `op` on the construct that starts at `needle`, listed at a
/// cursor one byte into it and resolved as the frame resolves it, then
/// formatted as `cheby fmt` writes it.
fn rewritten(name: &str, text: &str, op: RefactorOp, needle: &str) -> String {
    let case = case(name, &[("main.cheby", text)]);
    case.with(&[], |cx| {
        let at = offset(text, needle);
        let id = ActionId::Refactor { op, at };
        let cursor = TextRange::empty(at.checked_add(1).unwrap());
        let listed = provide(cx, cursor, &[]);
        assert!(
            listed
                .iter()
                .any(|action| action.data.as_ref() == Some(&id) && action.disabled.is_none()),
            "{op:?} listed at {needle:?}: {listed:?}"
        );
        let resolved = resolve_checked(cx, cursor, &id).unwrap();
        assert_eq!(check_refactor(cx.analyzed, &resolved), Ok(()));
        let edited = apply(text, &resolved.edits);
        cheby_fmt::format_source(&edited, 100).unwrap()
    })
}

/// A module whose `main` uses every function, with `body` after it.
fn module(body: &str) -> String {
    format!("//! A probe.\n\n{body}")
}

const GUARD_BOOL: &str = "fn early(n: Int) -> Int {
  guard n > 0 else {
    0
  }
  n
}

fn main() {
  assert early(1) == 1
}
";

const CASE_BOOL: &str = "fn early(n: Int) -> Int {
  case n > 0 {
    False => {
      0
    }
    True => {
      n
    }
  }
}

fn main() {
  assert early(1) == 1
}
";

const GUARD_LET: &str = "fn first(v: Option<Int>) -> Int {
  let guard Some(x) = v else {
    0
  }
  x + 1
}

fn main() {
  assert first(None) == 0
}
";

const CASE_LET: &str = "fn first(v: Option<Int>) -> Int {
  case v {
    Some(x) => {
      x + 1
    }
    _ => {
      0
    }
  }
}

fn main() {
  assert first(None) == 0
}
";

const ON_B: &str = "fn pick(b: Bool) -> Int {
  case b {
    True => 1
    False => 0
  }
}

fn main() {
  assert pick(True) == 1
}
";

const WITHOUT: &str = "fn pick(b: Bool) -> Int {
  case {
    b => 1
    _ => 0
  }
}

fn main() {
  assert pick(True) == 1
}
";

/// D-2165: the pairs that are identities come back as they were, after
/// `cheby fmt`: guard to `case` and back, for `guard` and `let guard`;
/// the spec's `case` forms to guard and back; and `case b` to
/// subjectless and back, both ways (D-2166).
#[test]
fn round_trips() {
    for (n, (start, there, needle, back, back_needle)) in [
        (
            GUARD_BOOL,
            RefactorOp::GuardToCase,
            "guard n",
            RefactorOp::CaseToGuard,
            "case n",
        ),
        (
            GUARD_LET,
            RefactorOp::GuardToCase,
            "let guard",
            RefactorOp::CaseToGuard,
            "case v",
        ),
        (
            CASE_BOOL,
            RefactorOp::CaseToGuard,
            "case n",
            RefactorOp::GuardToCase,
            "guard n",
        ),
        (
            CASE_LET,
            RefactorOp::CaseToGuard,
            "case v",
            RefactorOp::GuardToCase,
            "let guard",
        ),
        (
            ON_B,
            RefactorOp::CaseToSubjectless,
            "case b",
            RefactorOp::SubjectlessToCase,
            "case {",
        ),
        (
            WITHOUT,
            RefactorOp::SubjectlessToCase,
            "case {",
            RefactorOp::CaseToSubjectless,
            "case b",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = module(start);
        let once = rewritten(&format!("guard_round_{n}a"), &text, there, needle);
        assert_ne!(once, text, "{there:?} changed nothing");
        let twice = rewritten(&format!("guard_round_{n}b"), &once, back, back_needle);
        assert_eq!(twice, text, "{there:?} then {back:?}:\n{once}");
    }
}

/// The text of `case`s whose first two arms the tests below read.
const PATTERNS: &str = "//! Patterns.

type Shape {
  Circle,
  Square,
  Line,
}

type Wrap {
  Wrap(Int),
}

type Point {
  Point { x: Int, y: Int },
}

fn rows(v: Option<Int>, r: Result<Int, String>, b: Bool, s: Shape, xs: List<Int>, n: Int) -> Int {
  let r1 = case v {
    None => 0
    Some(x) => x
  }
  let r2 = case r {
    Ok(x) => x
    Err(_) => 0
  }
  let r3 = case b {
    True => 1
    False => 0
  }
  let r4 = case s {
    Circle => 1
    Square => 2
    _ => 3
  }
  let r5 = case v {
    Some(1) => 1
    Some(x) => x
    None => 0
  }
  let r6 = case s {
    Circle | Square => 1
    Square | Line => 2
  }
  let r7 = case n {
    0 => 0
    1 => 1
    _ => 2
  }
  let r8 = case v {
    Some(x) as w => x
    None => 0
  }
  let r9 = case xs {
    [] => 0
    [x, ..rest] => x
  }
  let r10 = case xs {
    [] => 0
    [x] => x
    _ => 0
  }
  let r11 = case xs {
    [] => 0
    [..rest] => 1
  }
  let r12 = case xs {
    [x] => x
    [x, y] => y
    _ => 0
  }
  let r13 = case v {
    _ => 0
    None => 1
  }
  let r14 = case xs {
    [x, ..rest] => x
    [] => 0
  }
  let r15 = case (v, b) {
    (None, _) => 0
    (Some(x), _) => x
  }
  let r16 = case v {
    (None) => 0
    Some(x) => x
  }
  let sum1 = r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8
  sum1 + r9 + r10 + r11 + r12 + r13 + r14 + r15 + r16
}

fn irrefutables(p: (Int, Int), w: Wrap, pt: Point, xs: List<Int>, v: Option<Int>) -> Int {
  let i1 = case p {
    _ => 0
    _ => 1
  }
  let i2 = case p {
    q => 0
    _ => 1
  }
  let i3 = case p {
    (a, c) => a + c
    _ => 1
  }
  let i4 = case p {
    (0, c) => c
    _ => 1
  }
  let i5 = case w {
    Wrap(k) => k
    _ => 1
  }
  let i6 = case w {
    Wrap(1) => 1
    _ => 1
  }
  let i7 = case pt {
    Point { x, y } => x + y
    _ => 1
  }
  let i8 = case pt {
    Point { x: 0, y } => y
    _ => 1
  }
  let i9 = case xs {
    [..] => 0
    _ => 1
  }
  let i10 = case xs {
    [..rest] => 0
    _ => 1
  }
  let i11 = case xs {
    [] => 0
    _ => 1
  }
  let i12 = case xs {
    [first, ..] => first
    _ => 1
  }
  let i13 = case v {
    Some(k) => k
    _ => 1
  }
  let i14 = case v {
    None | _ => 0
    _ => 1
  }
  let i15 = case v {
    (other) => 0
    _ => 1
  }
  let i16 = case v {
    Some(_) as whole => 0
    _ => 1
  }
  let i18 = case xs == [] {
    True => 0
    _ => 1
  }
  let i19 = case w {
    Wrap(_) | Wrap(2) => 0
    _ => 1
  }
  let sum1 = i1 + i2 + i3 + i4 + i5 + i6 + i7 + i8 + i9
  sum1 + i10 + i11 + i12 + i13 + i14 + i15 + i16 + i18 + i19
}

fn main() {
  let _r = rows(None, Ok(1), True, Circle, [], 0)
  let _i = irrefutables((1, 2), Wrap(1), Point { x: 1, y: 2 }, [], None)
}
";

/// The `case` that `let name = ` binds in `tree`.
fn let_case<'t>(tree: &'t SyntaxTree, name: &str) -> SyntaxNode<'t> {
    tree.root()
        .descendants()
        .filter(|node| node.kind() == K::LET_STMT)
        .find(|node| node.first_child().is_some_and(|pat| pat.text() == name))
        .and_then(|node| node.children().last())
        .filter(|node| node.kind() == K::CASE_EXPR)
        .unwrap_or_else(|| panic!("a `let {name} = case`"))
}

/// The patterns of the first two arms of `case`.
fn first_two<'t>(case: SyntaxNode<'t>) -> (SyntaxNode<'t>, SyntaxNode<'t>) {
    let mut arms = case
        .first_child_of_kind(K::CASE_BODY)
        .unwrap()
        .children()
        .filter(|arm| arm.kind() == K::CASE_ARM);
    let pattern = |arm: SyntaxNode<'t>| arm.first_child().unwrap();
    (pattern(arms.next().unwrap()), pattern(arms.next().unwrap()))
}

/// D-2164's table: constructors of one type, and the list shape, prove
/// two patterns disjoint, in either order; the same constructor, an
/// or-pattern, a literal, an `as`, a wildcard, a tuple, parentheses, a
/// list with no element against `[..rest]` and two lists with elements
/// prove nothing.
#[test]
fn disjoint_rows() {
    let case = case("guard_disjoint", &[("main.cheby", PATTERNS)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        for (name, want) in [
            ("r1", true),
            ("r2", true),
            ("r3", true),
            ("r4", true),
            ("r5", false),
            ("r6", false),
            ("r7", false),
            ("r8", false),
            ("r9", true),
            ("r10", true),
            ("r11", false),
            ("r12", false),
            ("r13", false),
            ("r14", true),
            ("r15", false),
            ("r16", false),
        ] {
            let node = let_case(tree, name);
            let body = rcx.body(node).expect("the body of `rows`");
            let (first, second) = first_two(node);
            assert_eq!(disjoint(cx.view, body, first, second), want, "{name}");
            assert_eq!(
                disjoint(cx.view, body, second, first),
                want,
                "{name} swapped"
            );
        }
    });
}

/// Spec §6.1's syntactic list (D-509), which W0008 reads.
#[test]
fn irrefutable_rows() {
    let case = case("guard_irrefutable", &[("main.cheby", PATTERNS)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        for (name, want) in [
            ("i1", true),
            ("i2", true),
            ("i3", true),
            ("i4", false),
            ("i5", true),
            ("i6", false),
            ("i7", true),
            ("i8", false),
            ("i9", true),
            ("i10", true),
            ("i11", false),
            ("i12", false),
            ("i13", false),
            ("i14", true),
            ("i15", true),
            ("i16", false),
            ("i18", false),
            ("i19", true),
        ] {
            let node = let_case(tree, name);
            let body = rcx.body(node).expect("the body of `irrefutables`");
            let (first, _) = first_two(node);
            assert_eq!(irrefutable(cx.view, body, first), want, "{name}");
        }
    });
}

const OVERLAP: &str = "//! Overlapping arms.

type Letter {
  A,
  B,
  C,
}

fn pick(x: Letter) -> Int {
  case x {
    A | B => 1
    B | C => 2
  }
}

fn first_some(v: Option<Int>) -> Int {
  case v {
    Some(1) => 1
    _ => 0
  }
}

fn main() {
  assert pick(B) + first_some(None) == 1
}
";

/// The text of `plan`'s one replacement, rendered alone.
fn plan_text(plan: Plan<'_>, tree: &SyntaxTree, text: &str) -> String {
    plan.replacement(tree, text)
        .pieces
        .iter()
        .map(|piece| match piece {
            Piece::Kept(range) => range.slice(text).unwrap().to_owned(),
            Piece::Written(new) => new.clone(),
        })
        .collect()
}

/// P-5: arms that are not provably disjoint keep the first arm as the
/// result, never the swapped form, which would change the result at `B`
/// (D-2164).
#[test]
fn overlap_never_swapped() {
    let case = case("guard_overlap", &[("main.cheby", OVERLAP)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        for (needle, want) in [
            ("case x", "let guard A | B = x else {\n2\n}\n1"),
            ("case v", "let guard Some(1) = v else {\n0\n}\n1"),
        ] {
            let node = node_at(tree, OVERLAP, needle, K::CASE_EXPR);
            let arms = two_arms(node).unwrap();
            let body = rcx.body(node).unwrap();
            let (first, second) = first_two(node);
            assert_eq!(
                result_arm(cx.view, body, arms, (first, second)),
                Some(arms),
                "{needle}"
            );
            let plan = to_guard(&rcx, node, Some(body)).expect("offered");
            assert_eq!(plan.title, "Rewrite as `let guard`");
            assert_eq!(plan_text(plan, tree, OVERLAP), want, "{needle}");
        }
    });
}

const SHAPES: &str = "//! Which arm becomes the result.

type Letter {
  A,
  B,
}

fn some_last(v: Option<Int>) -> Int {
  case v {
    None => 0
    Some(x) => x
  }
}

fn both_bind(r: Result<Int, Int>) -> Int {
  case r {
    Ok(x) => x
    Err(e) => e
  }
}

fn else_binds(v: Option<Int>) -> Int {
  case v {
    Some(1) => 1
    other => 0
  }
}

fn irrefutable_first(p: (Int, Int)) -> Int {
  case p {
    (a, b) => a + b
    _ => 0
  }
}

fn neither_binds(l: Letter) -> Int {
  case l {
    A => {
      let one = 1
      one + 1
    }
    B => 0
  }
}

fn neither_binds_short(l: Letter) -> Int {
  case l {
    A => 1
    B => 0
  }
}

fn lists(xs: List<Int>) -> Int {
  case xs {
    [] => 0
    [x, ..rest] => x
  }
}

fn false_first(b: Bool) -> Int {
  case b {
    False => 0
    True => 1
  }
}

fn true_wild(b: Bool) -> Int {
  case b {
    True => 1
    _ => 0
  }
}

fn false_wild(b: Bool) -> Int {
  case b {
    False => 0
    _ => 1
  }
}

fn conditions(n: Int) -> Int {
  case {
    n > 0 => 1
    _ => 0
  }
}

fn main() {
  let _a = some_last(None) + both_bind(Ok(1)) + else_binds(None) + irrefutable_first((1, 2))
  let _b = neither_binds(A) + neither_binds_short(A) + lists([]) + false_first(True)
  let _c = true_wild(True) + false_wild(True) + conditions(1)
}
";

/// `case` to guard's forms and refusals once its gates hold (D-1341,
/// D-1401, D-2164): the arm that binds becomes the result of disjoint
/// patterns; both arms binding, an `else` arm that binds and an
/// irrefutable result are refused; with neither binding, the longer arm by
/// lines, then the second (D-2179); a `Bool` gives `guard` with the `True` arm as
/// the result, in D-2166's forms.
#[test]
fn guard_plan_rows() {
    let case = case("guard_plan_rows", &[("main.cheby", SHAPES)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let plan = |needle: &str| {
            let at = offset(SHAPES, needle);
            let node = tree
                .root()
                .descendants()
                .find(|node| node.kind() == K::CASE_EXPR && node.text_range().start() > at)
                .unwrap();
            guard_plan(&rcx, node, two_arms(node).unwrap(), rcx.body(node))
                .map(|plan| (plan.title.clone(), plan_text(plan, tree, SHAPES)))
        };
        let guard = |text: &str| Some(("Rewrite as `guard`".to_owned(), text.to_owned()));
        let let_guard = |text: &str| Some(("Rewrite as `let guard`".to_owned(), text.to_owned()));
        assert_eq!(
            plan("fn some_last"),
            let_guard("let guard Some(x) = v else {\n0\n}\nx")
        );
        assert_eq!(plan("fn both_bind"), None);
        // Both disjoint arms bind: `result_arm` itself answers no result
        // arm, not only the `else` arm's binding test after it (D-1341).
        let both = tree
            .root()
            .descendants()
            .find(|node| {
                node.kind() == K::CASE_EXPR
                    && node.text_range().start() > offset(SHAPES, "fn both_bind")
            })
            .unwrap();
        let body = rcx.body(both).unwrap();
        let (first, second) = first_two(both);
        assert!(disjoint(cx.view, body, first, second));
        assert_eq!(
            result_arm(cx.view, body, two_arms(both).unwrap(), (first, second)),
            None
        );
        assert_eq!(plan("fn else_binds"), None);
        assert_eq!(plan("fn irrefutable_first"), None);
        assert_eq!(
            plan("fn neither_binds("),
            let_guard("let guard A = l else {\n0\n}\nlet one = 1\n      one + 1")
        );
        assert_eq!(
            plan("fn neither_binds_short"),
            let_guard("let guard B = l else {\n1\n}\n0")
        );
        assert_eq!(
            plan("fn lists"),
            let_guard("let guard [x, ..rest] = xs else {\n0\n}\nx")
        );
        assert_eq!(plan("fn false_first"), guard("guard b else {\n0\n}\n1"));
        assert_eq!(plan("fn true_wild"), guard("guard b else {\n0\n}\n1"));
        assert_eq!(
            plan("fn false_wild"),
            let_guard("let guard False = b else {\n1\n}\n0")
        );
        assert_eq!(plan("fn conditions"), guard("guard n > 0 else {\n0\n}\n1"));
    });
}

const GATES: &str = "//! The gates of `case` to guard.

type Shape {
  Circle,
  Square,
}

fn clear(b: Bool) -> Int {
  case b {
    True => 1
    False => 0
  }
}

fn not_last(b: Bool) -> Int {
  case b {
    True => 1
    False => 0
  }
  2
}

fn two_subjects(a: Bool, b: Bool) -> Int {
  case a, b {
    True, _ => 1
    False, _ => 0
  }
}

fn guarded(n: Int) -> Int {
  case n {
    0 when n > 1 => 1
    _ => 0
  }
}

fn three(n: Int) -> Int {
  case n {
    0 => 0
    1 => 1
    _ => 2
  }
}

fn missing(s: Shape) -> Int {
  case s {
    Circle => 1
  }
}

fn two_missing(n: Int) -> Int {
  case n {
    0 => 0
    1 => 1
  }
}

fn main() {
  let _a = clear(True) + not_last(True) + two_subjects(True, False) + guarded(0)
  let _b = three(0) + missing(Square) + two_missing(0)
}
";

/// The gates of `case` to guard (D-1401, D-2163): the last statement of
/// its block, two arms, no `when`, at most one subject, a report with no
/// diagnostic over the `case`, and a `CaseFact` that misses nothing, also
/// under a report that shows no diagnostic.
#[test]
fn to_guard_gates() {
    let case = case("guard_gates", &[("main.cheby", GATES)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let at = |cx: &FixCx<'_>, needle: &str| {
            let rcx = RefactorCx { fix: cx, tree };
            let node = node_at(tree, GATES, needle, K::CASE_EXPR);
            to_guard(&rcx, node, rcx.body(node)).map(|plan| plan.title)
        };
        assert_eq!(
            at(cx, "case b {\n    True => 1\n    False => 0\n  }\n}"),
            Some("Rewrite as `guard`".to_owned())
        );
        assert_eq!(
            at(cx, "case b {\n    True => 1\n    False => 0\n  }\n  2"),
            None
        );
        assert_eq!(at(cx, "case a, b"), None);
        assert_eq!(at(cx, "case n {\n    0 when"), None);
        assert_eq!(at(cx, "case n {\n    0 => 0\n    1 => 1\n    _"), None);
        // E0061 stands over the `case` with a missing row.
        assert_eq!(at(cx, "case s {\n    Circle => 1\n  }"), None);
        assert_eq!(at(cx, "case n {\n    0 => 0\n    1 => 1\n  }"), None);
        // A report with no diagnostic: the `CaseFact` still refuses.
        let report = cx.report.unwrap();
        let empty = FileReport {
            text: Arc::clone(&report.text),
            origin: report.origin,
            version: report.version,
            hash: report.hash,
            diagnostics: Vec::new(),
        };
        let clear = FixCx {
            report: Some(&empty),
            ..*cx
        };
        assert_eq!(at(&clear, "case s {\n    Circle => 1\n  }"), None);
        // Two arms that miss rows: only the `CaseFact` stands in the way.
        assert_eq!(at(&clear, "case n {\n    0 => 0\n    1 => 1\n  }"), None);
        assert_eq!(at(&clear, "case n {\n    0 => 0\n    1 => 1\n    _"), None);
        // A lagging report is none (D-1685).
        let lagging = FixCx {
            report: None,
            ..*cx
        };
        assert_eq!(
            at(&lagging, "case b {\n    True => 1\n    False => 0\n  }\n}"),
            None
        );
    });
}

const GUARDS: &str = "//! Guards to `case`.

type Point {
  Point { x: Int, y: Int },
}

fn plain(n: Int) -> Int {
  guard n > 0 else {
    0
  }
  n
}

fn annotated(v: Option<Int>) -> Int {
  let guard Some(x): Option<Int> = v else {
    0
  }
  x
}

fn nothing_after(n: Int) {
  guard n > 0 else {
    Nil
  }
}

fn comment_after(n: Int) {
  guard n > 0 else {
    Nil
  }
  // nothing but a comment
}

fn record(p: Point) -> Int {
  guard p == Point { x: 0, y: 0 } else {
    1
  }
  2
}

fn record_subjectless(p: Point) -> Int {
  case {
    p == Point { x: 0, y: 0 } => 1
    _ => 2
  }
}

fn main() {
  let _a = plain(1) + annotated(None) + record(Point { x: 0, y: 0 })
  let _b = record_subjectless(Point { x: 1, y: 0 })
  nothing_after(1)
  comment_after(1)
}
";

/// Guard to `case` (D-2165): the spec's form, not offered for an annotated
/// `let guard` nor with nothing after the guard, a comment alone
/// included; a subject that would not read as itself gains parentheses by
/// reparse (R-16), for guard to `case` and for subjectless to `case`.
#[test]
fn to_case_rows() {
    let case = case("guard_to_case", &[("main.cheby", GUARDS)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let guard = |needle: &str| node_at(tree, GUARDS, needle, K::GUARD_STMT);
        let text = |plan: Option<Plan<'_>>| plan.map(|plan| plan_text(plan, tree, GUARDS));
        assert_eq!(
            text(to_case(&rcx, guard("guard n > 0 else {\n    0"))),
            Some("case n > 0 {\nFalse => {\n0\n}\nTrue => {\nn\n}\n}".to_owned())
        );
        assert!(to_case(&rcx, guard("let guard Some(x): Option")).is_none());
        assert!(to_case(&rcx, guard("guard n > 0 else {\n    Nil\n  }\n}")).is_none());
        assert!(
            to_case(
                &rcx,
                guard("guard n > 0 else {\n    Nil\n  }\n  // nothing")
            )
            .is_none()
        );
        assert_eq!(
            text(to_case(&rcx, guard("guard p =="))),
            Some(
                "case (p == Point { x: 0, y: 0 }) {\nFalse => {\n1\n}\nTrue => {\n2\n}\n}"
                    .to_owned()
            )
        );
        let subjectless = node_at(tree, GUARDS, "case {", K::CASE_EXPR);
        assert_eq!(
            text(from_subjectless(&rcx, subjectless)),
            Some("case (p == Point { x: 0, y: 0 }) {\nTrue => 1\nFalse => 2\n}".to_owned())
        );
        // Through `write` as resolve reads it, the same parentheses.
        let written = write(&rcx, RefactorOp::GuardToCase, guard("guard p ==")).unwrap();
        assert!(written[0].pieces.contains(&Piece::Written("(".to_owned())));
        // An op of another module is no longer offered here.
        assert!(write(&rcx, RefactorOp::CallsToPipeline, guard("guard p ==")).is_err());
        assert!(write(&rcx, RefactorOp::CaseToGuard, guard("guard p ==")).is_err());
    });
}

const SUBJECTLESS: &str = "//! `case b` and subjectless.

fn tf(b: Bool) -> Int {
  case b {
    True => 1
    False => 0
  }
}

fn ft(b: Bool) -> Int {
  case b {
    False => 0
    True => 1
  }
}

fn tw(b: Bool) -> Int {
  case b {
    True => 1
    _ => 0
  }
}

fn fw(b: Bool) -> Int {
  case b {
    False => 0
    _ => 1
  }
}

fn guarded(b: Bool) -> Int {
  case b {
    True when b => 1
    _ => 0
  }
}

fn three(n: Int) -> Int {
  case {
    n > 1 => 2
    n > 0 => 1
    _ => 0
  }
}

fn long(first_long_name: Int, second_long_name: Int) -> Int {
  case {
    first_long_name > second_long_name => 1
    _ => 0
  }
}

fn main() {
  let _a = tf(True) + ft(True) + tw(True) + fw(True) + guarded(True) + three(1)
  let _b = long(1, 2)
}
";

/// D-2166: all three two-arm `Bool` forms become `case { b => x _ => y }`,
/// a `False`-first one with its arms swapped; `False` and `_`, a `when`
/// and three arms get nothing; back, `case b { True => x False => y }`,
/// titled with the condition cut at 30 characters (D-2159, D-2180).
#[test]
fn subjectless_rows() {
    let case = case("guard_subjectless", &[("main.cheby", SUBJECTLESS)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let in_fn = |name: &str| {
            let at = offset(SUBJECTLESS, &format!("fn {name}("));
            tree.root()
                .descendants()
                .find(|node| node.kind() == K::CASE_EXPR && node.text_range().start() > at)
                .unwrap()
        };
        let text = |plan: Option<Plan<'_>>| plan.map(|plan| plan_text(plan, tree, SUBJECTLESS));
        let drop_subject = |node| to_subjectless(node, rcx.body(node));
        let want = Some("case {\nb => 1\n_ => 0\n}".to_owned());
        assert_eq!(text(drop_subject(in_fn("tf"))), want);
        assert_eq!(text(drop_subject(in_fn("ft"))), want);
        assert_eq!(text(drop_subject(in_fn("tw"))), want);
        assert!(drop_subject(in_fn("fw")).is_none());
        assert!(drop_subject(in_fn("guarded")).is_none());
        assert!(from_subjectless(&rcx, in_fn("three")).is_none());
        assert!(drop_subject(in_fn("three")).is_none());
        assert!(from_subjectless(&rcx, in_fn("tf")).is_none());
        let back = from_subjectless(&rcx, in_fn("long")).unwrap();
        assert_eq!(
            back.title,
            "Rewrite as `case` on `first_long_name > second_long_…`"
        );
        assert_eq!(
            plan_text(back, tree, SUBJECTLESS),
            "case first_long_name > second_long_name {\nTrue => 1\nFalse => 0\n}"
        );
    });
}

/// D-2180's cut (D-2159): white space as one space, at most 30
/// characters, code points, then `…`.
#[test]
fn cut_rows() {
    assert_eq!(cut("b"), "b");
    assert_eq!(cut("a &&\n    b"), "a && b");
    let thirty = "x".repeat(30);
    assert_eq!(cut(&thirty), thirty);
    assert_eq!(cut(&format!("{thirty}y")), format!("{thirty}…"));
    assert_eq!(cut(&"é".repeat(31)), format!("{}…", "é".repeat(30)));
}

const HIDES: &str = "//! A module with its own `True`.

type Flag {
  True,
  Other,
}

fn flag() -> Flag {
  True
}

fn early(n: Int) -> Int {
  guard n > 0 else {
    0
  }
  n
}

fn pick(n: Int) -> Int {
  case {
    n > 0 => 1
    _ => 0
  }
}

fn main() {
  let _f = flag()
  let _n = early(1) + pick(1)
}
";

/// D-1678: nothing that writes `True` or `False` where the module hides
/// `True`: neither guard to `case` on a `Bool` nor subjectless to `case`,
/// while `case` to guard, which writes neither, is still offered.
#[test]
fn hidden_true() {
    let case = case("guard_hides_true", &[("main.cheby", HIDES)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        assert!(to_case(&rcx, node_at(tree, HIDES, "guard n", K::GUARD_STMT)).is_none());
        let subjectless = node_at(tree, HIDES, "case {", K::CASE_EXPR);
        assert!(from_subjectless(&rcx, subjectless).is_none());
        assert!(to_guard(&rcx, subjectless, rcx.body(subjectless)).is_some());
    });
}

const LISTED: &str = "//! What the listing holds.

fn tf(b: Bool) -> Int {
  case b {
    True => 1
    False => 0
  }
}

fn early(n: Int) -> Int {
  guard n > 0 else {
    // kept
    0
  } // after
  n
}

fn gap(b: Bool) -> Int {
  case b {
    // dropped
    True => 1
    False => 0
  }
}

fn main() {
  let _a = tf(True) + early(1) + gap(True)
}
";

/// The offers at a cursor on each construct (D-2157), in order, with
/// their ids at the construct's start, and `drops_comment` for a comment
/// between arms (D-1401) but not for one in the `else` block or the rest.
#[test]
fn offers_at_points() {
    let case = case("guard_offers", &[("main.cheby", LISTED)]);
    case.with(&[], |cx| {
        let tree = cx.view.tree().unwrap();
        let rcx = RefactorCx { fix: cx, tree };
        let at = |needle: &str| {
            let start = offset(LISTED, needle);
            let found = candidates(tree, TextRange::empty(start.checked_add(1).unwrap()));
            offers(&rcx, &found)
                .into_iter()
                .map(|offer| {
                    assert_eq!(offer.at, start, "{needle}");
                    (offer.op, offer.title, offer.drops_comment)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            at("case b {\n    True"),
            [
                (
                    RefactorOp::CaseToGuard,
                    "Rewrite as `guard`".to_owned(),
                    false
                ),
                (
                    RefactorOp::CaseToSubjectless,
                    "Rewrite as `case` without a subject".to_owned(),
                    false
                ),
            ]
        );
        assert_eq!(
            at("guard n"),
            [(
                RefactorOp::GuardToCase,
                "Rewrite as `case`".to_owned(),
                false
            )]
        );
        let gap = at("case b {\n    // dropped");
        assert!(gap.iter().all(|(_, _, drops)| *drops), "{gap:?}");
        assert_eq!(gap.len(), 2);
        // The binding test reads the body's resolution.
        let body = rcx
            .body(node_at(tree, LISTED, "case b {\n    True", K::CASE_EXPR))
            .unwrap();
        let (first, _) = first_two(node_at(tree, LISTED, "case b {\n    True", K::CASE_EXPR));
        assert!(!binds(body, first));
    });
}
