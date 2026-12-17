//! `case` and guard (X §6.7): `case` to guard, guard to `case`, and `case`
//! on a `Bool` to subjectless and back (D-1340, D-1341, D-1401, D-2163 to
//! D-2166).
//!
//! - **`case` to guard** ("Rewrite as `guard`" or "Rewrite as `let
//!   guard`", D-2159), on a `case` that is the last statement of its block,
//!   with two arms, no `when`, and one subject or none. It waits for a
//!   current report that does not count as substituted, with no diagnostic
//!   over the `case` ([`case_clear`], D-2163, D-2178), and a `case` with a
//!   subject needs a `CaseFact` with no missing row, no `more` and no
//!   `too_complex` (D-1401). A subjectless `case {
//!   c => r _ => b }` becomes `guard c else { b }`, then `r`. A `case` on
//!   a `Bool` in one of D-2166's three forms becomes `guard c else { b }`
//!   with the `True` arm as `r`. Any other becomes `let guard p = e else {
//!   b }`, then `r`: the result is the first arm, unless D-2164's
//!   syntactic test proves the two patterns disjoint, when it is the arm
//!   that binds, and with neither binding the longer by lines, then the
//!   second (X §6.7, D-2179). The `else` arm binds nothing (D-1341), and an
//!   irrefutable result pattern is refused, since it would be W0008.
//! - **Guard to `case`** ("Rewrite as `case`"), on a guard with no type
//!   annotation and a statement after it, in spec §5.18.1's form only
//!   (D-2165): `case c { False => { b } True => { rest } }` and `case e {
//!   p => { rest } _ => { b } }`.
//! - **`case b` and subjectless** ("Rewrite as `case` without a subject"
//!   and "Rewrite as `case` on `b`", D-2166): a two-arm `case` on a
//!   `Bool` in any of its three forms becomes `case { b => x _ => y }`, and
//!   back `case b { True => x False => y }`.
//!
//! Every rewrite is one replacement of the construct, the guard with the
//! rest of its block for guard to `case`, whose kept slices are the
//! subject or condition, each pattern, each arm's value or its block's
//! inside, the `else` block's inside and the rest. A comment elsewhere in
//! the replaced range makes the offer `disabled` (D-1401, D-1690). A
//! written `True` or `False` is checked by [`writes_prelude_ok`]
//! (D-1678). A subject or condition that would not read as itself in its
//! new place, such as `p == Point { x: 0 }` as a subject, is parenthesized,
//! as a reparse decides on resolve (R-16).

use std::sync::Arc;

use cheby_driver::analysis::{
    BodyRes, DefId, DefIndex, DefKind, ModuleView, Res, TextRange, builtin,
};
use cheby_syntax::ast::{AstNode, CaseArm, CondArm, GuardStmt};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken, SyntaxTree};

use super::{
    Candidates, Offer, RefactorCx, RefactorOp, case_clear, gone, last_in_block, writes_prelude_ok,
};
use crate::features::ide::rewrite::{Piece, Replacement, applied, drops_comment, render};
use crate::features::ide::{Refusal, scope};

/// The offers at `at` (G2-Q9, D-2157), built from the tree, the facts and
/// the resolution, with no reparse (G2 plan §1.8): those of the `case`
/// candidate, then the guard's.
pub(crate) fn offers(cx: &RefactorCx<'_>, at: &Candidates<'_>) -> Vec<Offer> {
    let mut plans = Vec::new();
    if let Some(case) = at.case {
        // The body is read once for the construct (`RefactorCx::body`).
        let body = cx.body(case);
        plans.extend(to_guard(cx, case, body));
        plans.extend(to_subjectless(case, body));
        plans.extend(from_subjectless(cx, case));
    }
    if let Some(guard) = at.guard {
        plans.extend(to_case(cx, guard));
    }
    plans.into_iter().map(|plan| plan.offer(cx.tree)).collect()
}

/// The replacements of `op` at `node`, read from `op` alone (P-2): the
/// listing's checks again, on the snapshot the resolve reads.
///
/// # Errors
///
/// A [`Refusal`] when `op` is not one of this module's, or is no longer
/// offered at `node`.
pub(crate) fn write(
    cx: &RefactorCx<'_>,
    op: RefactorOp,
    node: SyntaxNode<'_>,
) -> Result<Vec<Replacement>, Refusal> {
    let plan = match op {
        RefactorOp::CaseToGuard => to_guard(cx, node, cx.body(node)),
        RefactorOp::GuardToCase => to_case(cx, node),
        RefactorOp::CaseToSubjectless => to_subjectless(node, cx.body(node)),
        RefactorOp::SubjectlessToCase => from_subjectless(cx, node),
        RefactorOp::CallToPipe { .. }
        | RefactorOp::CallsToPipeline
        | RefactorOp::StageToCall { .. }
        | RefactorOp::PipelineToCalls
        | RefactorOp::UseToCallback
        | RefactorOp::CallbackToUse
        | RefactorOp::AnnotateBinding
        | RefactorOp::AnnotateResult
        | RefactorOp::ExtractLet { .. }
        | RefactorOp::ExtractFunction { .. }
        | RefactorOp::InlineLet
        | RefactorOp::PromoteLocalFn => None,
    };
    let plan = plan.ok_or_else(gone)?;
    Ok(vec![plan.replacement(cx.tree, cx.fix.text)])
}

/// A rewrite planned at listing: what it is, and its one replacement.
struct Plan<'t> {
    /// What it does.
    op: RefactorOp,
    /// The construct: the `case`, or the guard.
    node: SyntaxNode<'t>,
    /// Its title (D-2159).
    title: String,
    /// The replaced range.
    replaced: TextRange,
    /// What replaces it, with no parentheses added.
    pieces: Vec<Piece>,
    /// The kept piece that must read as the written `case`'s subject or
    /// first condition, by its index in `pieces` (R-16).
    reads: Option<(usize, Reads)>,
}

/// Where a kept piece must read as itself in the written `case`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reads {
    /// As its one subject.
    Subject,
    /// As the condition of its first arm, a subjectless `case`'s.
    Condition,
}

impl Plan<'_> {
    /// The listing's offer: `disabled` when a comment of the replaced
    /// range is in no kept slice (D-1401, G2 plan §1.8).
    fn offer(self, tree: &SyntaxTree) -> Offer {
        let kept: Vec<TextRange> = self
            .pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Kept(range) => Some(*range),
                Piece::Written(_) => None,
            })
            .collect();
        Offer {
            op: self.op,
            at: self.node.text_range().start(),
            title: self.title,
            drops_comment: drops_comment(tree, self.replaced, &kept),
        }
    }

    /// The replacement, with the subject or condition in parentheses where
    /// the reparsed text would not read it as itself (R-16).
    fn replacement(self, tree: &SyntaxTree, text: &str) -> Replacement {
        let mut replacement = Replacement {
            range: self.replaced,
            pieces: self.pieces,
        };
        if let Some((at, how)) = self.reads
            && !reads_as(tree, text, &replacement, at, how)
            && let Some(after) = at.checked_add(1)
        {
            replacement
                .pieces
                .insert(after, Piece::Written(")".to_owned()));
            replacement
                .pieces
                .insert(at, Piece::Written("(".to_owned()));
        }
        replacement
    }
}

/// Whether `r` applied to `text` gives a `case` at its start whose one
/// subject, or first arm's condition, as `how` says, is the text of kept
/// piece `at`, in a body of two arms.
fn reads_as(tree: &SyntaxTree, text: &str, r: &Replacement, at: usize, how: Reads) -> bool {
    let Some(Piece::Kept(want)) = r.pieces.get(at) else {
        return false;
    };
    let Some(want) = want.slice(text) else {
        return false;
    };
    let out = render(text, tree, r);
    let Some(new) = applied(text, &[(r.range, out.text)]) else {
        return false;
    };
    let parsed = cheby_syntax::parse(tree.file(), Arc::from(new.as_str()));
    let start = r.range.start();
    let Some(case) = parsed
        .tree()
        .root()
        .token_at_offset(start)
        .and_then(|token| {
            token
                .parent()?
                .ancestors()
                .take_while(|node| node.text_range().start() == start)
                .filter(|node| node.kind() == K::CASE_EXPR)
                .last()
        })
    else {
        return false;
    };
    let Some(arms) = two_arms(case) else {
        return false;
    };
    match how {
        Reads::Subject => matches!(subjects(case).as_slice(), [one] if one.text() == want),
        Reads::Condition => {
            subjects(case).is_empty()
                && CondArm::cast(arms.0)
                    .and_then(CondArm::condition)
                    .is_some_and(|condition| condition.syntax().text() == want)
        }
    }
}

/// `case` to guard (module doc): the gates, then [`guard_plan`]. `body`
/// is `cx.body(case)`, read once by the caller.
fn to_guard<'t>(
    cx: &RefactorCx<'_>,
    case: SyntaxNode<'t>,
    body: Option<&BodyRes>,
) -> Option<Plan<'t>> {
    last_in_block(case)?;
    let arms = two_arms(case)?;
    if !case_clear(cx.fix, case.text_range()) {
        return None;
    }
    if !subjects(case).is_empty() && !complete(cx, case) {
        return None;
    }
    guard_plan(cx, case, arms, body)
}

/// `case` to guard on `case` and its two `arms`, once its gates hold: the
/// form, the result arm and the `else` arm (module doc). `None` for two
/// subjects, a subjectless `case` not of the form `c => r _ => b`, an
/// `else` arm that binds (D-1341), or an irrefutable result pattern
/// (W0008). `body` is `cx.body(case)`.
fn guard_plan<'t>(
    cx: &RefactorCx<'_>,
    case: SyntaxNode<'t>,
    arms: (SyntaxNode<'t>, SyntaxNode<'t>),
    body: Option<&BodyRes>,
) -> Option<Plan<'t>> {
    let (title, head, result, other) = match subjects(case).as_slice() {
        [] => {
            let (condition, result, other) = subjectless_arms(arms)?;
            ("guard", guard_head(condition), result, other)
        }
        [subject] => {
            let body = body?;
            let view = cx.fix.view;
            let first = one_pattern(arms.0)?;
            let second = one_pattern(arms.1)?;
            if let Some(truth) = bool_form(body, first, second) {
                let (result, other) = if truth { arms } else { (arms.1, arms.0) };
                (
                    "guard",
                    guard_head(*subject),
                    arm_body(result)?,
                    arm_body(other)?,
                )
            } else {
                let (result, other) = result_arm(view, body, arms, (first, second))?;
                let pattern = one_pattern(result)?;
                if binds(body, one_pattern(other)?) || irrefutable(view, body, pattern) {
                    return None;
                }
                let head = vec![
                    Piece::Written("let guard ".to_owned()),
                    Piece::Kept(pattern.text_range()),
                    Piece::Written(" = ".to_owned()),
                    Piece::Kept(subject.text_range()),
                ];
                ("let guard", head, arm_body(result)?, arm_body(other)?)
            }
        }
        _ => return None,
    };
    let mut pieces = head;
    pieces.push(Piece::Written(" else {\n".to_owned()));
    pieces.extend(statements(other));
    pieces.push(Piece::Written("\n}\n".to_owned()));
    pieces.extend(statements(result));
    Some(Plan {
        op: RefactorOp::CaseToGuard,
        node: case,
        title: format!("Rewrite as `{title}`"),
        replaced: case.text_range(),
        pieces,
        reads: None,
    })
}

/// The start of `guard c`, with `c` kept.
fn guard_head(condition: SyntaxNode<'_>) -> Vec<Piece> {
    vec![
        Piece::Written("guard ".to_owned()),
        Piece::Kept(condition.text_range()),
    ]
}

/// The condition, the result arm's body and the `_` arm's body of a
/// subjectless `case { c => r _ => b }`.
fn subjectless_arms<'t>(
    (first, second): (SyntaxNode<'t>, SyntaxNode<'t>),
) -> Option<(SyntaxNode<'t>, Body, Body)> {
    let first = CondArm::cast(first)?;
    let second = CondArm::cast(second)?;
    if first.is_default() || !second.is_default() {
        return None;
    }
    let condition = first.condition()?.syntax();
    Some((
        condition,
        arm_body(first.syntax())?,
        arm_body(second.syntax())?,
    ))
}

/// The result arm and the `else` arm of a `case` with a subject that is
/// not one of D-2166's `Bool` forms: the first and the second, unless
/// D-2164's test proves the patterns disjoint, when the result is the arm
/// that binds, and with neither binding the longer by lines, then the
/// second (X §6.7, D-2179). `None` when both arms bind (D-1341).
fn result_arm<'t>(
    view: ModuleView<'_>,
    body: &BodyRes,
    arms: (SyntaxNode<'t>, SyntaxNode<'t>),
    (first, second): (SyntaxNode<'_>, SyntaxNode<'_>),
) -> Option<(SyntaxNode<'t>, SyntaxNode<'t>)> {
    let swapped = (arms.1, arms.0);
    if !disjoint(view, body, first, second) {
        return Some(arms);
    }
    match (binds(body, first), binds(body, second)) {
        // `guard_plan` would refuse it too, by the `else` arm's binding.
        (true, true) => None,
        (true, false) => Some(arms),
        (false, true) => Some(swapped),
        (false, false) => {
            let lines = |arm: SyntaxNode<'_>| arm.text().lines().count();
            Some(if lines(arms.0) > lines(arms.1) {
                arms
            } else {
                swapped
            })
        }
    }
}

/// Guard to `case` (module doc).
fn to_case<'t>(cx: &RefactorCx<'_>, guard: SyntaxNode<'t>) -> Option<Plan<'t>> {
    let stmt = GuardStmt::cast(guard)?;
    let block = guard.parent().filter(|p| p.kind() == K::BLOCK)?;
    if stmt.ty().is_some() || guard.next_sibling().is_none() {
        return None;
    }
    let value = stmt.value()?.syntax();
    let other = match interior(stmt.else_block()?.syntax())? {
        Inside::Empty => None,
        Inside::Slice(range) => Some(range),
    };
    let rest = TextRange::new(
        solid_after(guard.last_token()?)?.text_range().start(),
        solid_before(block.last_token().filter(|t| t.kind() == K::R_BRACE)?)?
            .text_range()
            .end(),
    );
    let mut pieces = vec![
        Piece::Written("case ".to_owned()),
        Piece::Kept(value.text_range()),
    ];
    if let Some(pattern) = stmt.pattern() {
        pieces.push(Piece::Written(" {\n".to_owned()));
        pieces.push(Piece::Kept(pattern.syntax().text_range()));
        pieces.push(Piece::Written(" => {\n".to_owned()));
        pieces.push(Piece::Kept(rest));
        pieces.push(Piece::Written("\n}\n_ => {\n".to_owned()));
        pieces.extend(other.map(Piece::Kept));
    } else {
        if !writes_prelude_ok(cx.fix, guard.text_range().start(), &["True", "False"]) {
            return None;
        }
        pieces.push(Piece::Written(" {\nFalse => {\n".to_owned()));
        pieces.extend(other.map(Piece::Kept));
        pieces.push(Piece::Written("\n}\nTrue => {\n".to_owned()));
        pieces.push(Piece::Kept(rest));
    }
    pieces.push(Piece::Written("\n}\n}".to_owned()));
    Some(Plan {
        op: RefactorOp::GuardToCase,
        node: guard,
        title: "Rewrite as `case`".to_owned(),
        replaced: TextRange::new(guard.text_range().start(), rest.end()),
        pieces,
        reads: Some((1, Reads::Subject)),
    })
}

/// `case b` on a `Bool` to subjectless (D-2166). `body` is
/// `cx.body(case)`.
fn to_subjectless<'t>(case: SyntaxNode<'t>, body: Option<&BodyRes>) -> Option<Plan<'t>> {
    let [subject] = subjects(case).as_slice().try_into().ok()?;
    let arms = two_arms(case)?;
    let truth = bool_form(body?, one_pattern(arms.0)?, one_pattern(arms.1)?)?;
    let (x, y) = if truth { arms } else { (arms.1, arms.0) };
    let pieces = vec![
        Piece::Written("case {\n".to_owned()),
        Piece::Kept(subject.text_range()),
        Piece::Written(" => ".to_owned()),
        Piece::Kept(arm_value(x)?.text_range()),
        Piece::Written("\n_ => ".to_owned()),
        Piece::Kept(arm_value(y)?.text_range()),
        Piece::Written("\n}".to_owned()),
    ];
    Some(Plan {
        op: RefactorOp::CaseToSubjectless,
        node: case,
        title: "Rewrite as `case` without a subject".to_owned(),
        replaced: case.text_range(),
        pieces,
        reads: Some((1, Reads::Condition)),
    })
}

/// A subjectless `case { b => x _ => y }` to `case b { True => x False =>
/// y }` (D-2166).
fn from_subjectless<'t>(cx: &RefactorCx<'_>, case: SyntaxNode<'t>) -> Option<Plan<'t>> {
    if !subjects(case).is_empty() {
        return None;
    }
    let arms = two_arms(case)?;
    let first = CondArm::cast(arms.0)?;
    let second = CondArm::cast(arms.1)?;
    if first.is_default() || !second.is_default() {
        return None;
    }
    if !writes_prelude_ok(cx.fix, case.text_range().start(), &["True", "False"]) {
        return None;
    }
    let condition = first.condition()?.syntax();
    let pieces = vec![
        Piece::Written("case ".to_owned()),
        Piece::Kept(condition.text_range()),
        Piece::Written(" {\nTrue => ".to_owned()),
        Piece::Kept(arm_value(arms.0)?.text_range()),
        Piece::Written("\nFalse => ".to_owned()),
        Piece::Kept(arm_value(arms.1)?.text_range()),
        Piece::Written("\n}".to_owned()),
    ];
    Some(Plan {
        op: RefactorOp::SubjectlessToCase,
        node: case,
        title: format!("Rewrite as `case` on `{}`", cut(condition.text())),
        replaced: case.text_range(),
        pieces,
        reads: Some((1, Reads::Subject)),
    })
}

/// `text` for a title (D-2159, D-2180): its white space runs as one space,
/// cut at 30 characters, code points, with `…` after.
pub(super) fn cut(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= 30 {
        return flat;
    }
    let mut out: String = flat.chars().take(30).collect();
    out.push('…');
    out
}

/// The subjects of `case`, in order: its children before the body.
fn subjects(case: SyntaxNode<'_>) -> Vec<SyntaxNode<'_>> {
    case.children()
        .take_while(|child| child.kind() != K::CASE_BODY)
        .collect()
}

/// The two arms of `case`, when it has exactly two and neither has a
/// `when`.
fn two_arms(case: SyntaxNode<'_>) -> Option<(SyntaxNode<'_>, SyntaxNode<'_>)> {
    let body = case.first_child_of_kind(K::CASE_BODY)?;
    let mut arms = body
        .children()
        .filter(|arm| matches!(arm.kind(), K::CASE_ARM | K::COND_ARM));
    let (first, second) = (arms.next()?, arms.next()?);
    let when = |arm: SyntaxNode<'_>| CaseArm::cast(arm).is_some_and(|arm| arm.guard().is_some());
    (arms.next().is_none() && !when(first) && !when(second)).then_some((first, second))
}

/// The one pattern of `arm`, a `CASE_ARM`.
fn one_pattern(arm: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    let mut patterns = CaseArm::cast(arm)?.patterns();
    let pattern = patterns.next()?.syntax();
    patterns.next().is_none().then_some(pattern)
}

/// The expression after an arm's `=>`.
fn arm_value(arm: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    match CaseArm::cast(arm) {
        Some(arm) => arm.body().map(AstNode::syntax),
        None => CondArm::cast(arm)?.body().map(AstNode::syntax),
    }
}

/// What an arm's body moves as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Body {
    /// A block's inside: its statements move as one kept slice.
    Block(Inside),
    /// A value, which stays a statement.
    Value(TextRange),
}

/// The body of `arm` (module doc).
fn arm_body(arm: SyntaxNode<'_>) -> Option<Body> {
    let value = arm_value(arm)?;
    Some(if value.kind() == K::BLOCK {
        Body::Block(interior(value)?)
    } else {
        Body::Value(value.text_range())
    })
}

/// The kept slice of `body`, if it has one.
fn statements(body: Body) -> Option<Piece> {
    match body {
        Body::Block(Inside::Empty) => None,
        Body::Block(Inside::Slice(range)) | Body::Value(range) => Some(Piece::Kept(range)),
    }
}

/// The inside of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inside {
    /// Nothing between its braces but white space.
    Empty,
    /// Its statements and comments, from the first to the last.
    Slice(TextRange),
}

/// The inside of `block`, from the first token after its `{` that is
/// neither white space nor a line break, comments included, to the last
/// such token before its `}`; `None` for a block with a brace missing.
fn interior(block: SyntaxNode<'_>) -> Option<Inside> {
    let open = block.first_token().filter(|t| t.kind() == K::L_BRACE)?;
    let close = block.last_token().filter(|t| t.kind() == K::R_BRACE)?;
    let first = solid_after(open)?;
    if first == close {
        return Some(Inside::Empty);
    }
    let last = solid_before(close)?;
    Some(Inside::Slice(TextRange::new(
        first.text_range().start(),
        last.text_range().end(),
    )))
}

/// The first token after `token` that is neither white space nor a line
/// break.
fn solid_after(token: SyntaxToken<'_>) -> Option<SyntaxToken<'_>> {
    let mut at = token.next_token();
    while let Some(next) = at {
        if !matches!(next.kind(), K::WHITESPACE | K::NEWLINE) {
            return Some(next);
        }
        at = next.next_token();
    }
    None
}

/// The last token before `token` that is neither white space nor a line
/// break.
fn solid_before(token: SyntaxToken<'_>) -> Option<SyntaxToken<'_>> {
    let mut at = token.prev_token();
    while let Some(prev) = at {
        if !matches!(prev.kind(), K::WHITESPACE | K::NEWLINE) {
            return Some(prev);
        }
        at = prev.prev_token();
    }
    None
}

/// Whether the `case`'s `CaseFact` exists and misses nothing: no missing
/// row, no `more` and no `too_complex` (D-1401). A `case` of two arms
/// never sets `more` or `too_complex` today; they are read so the gate
/// stays D-1401's if the check ever does. The fact is looked up by the
/// body's item, which `RefactorCx::body` does not give.
fn complete(cx: &RefactorCx<'_>, case: SyntaxNode<'_>) -> bool {
    let view = cx.fix.view;
    scope::body_at(view, case.text_range().start())
        .and_then(|item| view.facts()?.body(item)?.case(case.id()))
        .is_some_and(|fact| fact.missing.is_empty() && !fact.more && !fact.too_complex)
}

/// Whether `first` and `second`, a two-arm `case`'s patterns, are one of
/// D-2166's `Bool` forms, `True` and `False` in either order or `True`
/// and `_`, by the body's resolution: `Some(true)` when the first arm is
/// the `True` arm, `Some(false)` when the second is.
fn bool_form(body: &BodyRes, first: SyntaxNode<'_>, second: SyntaxNode<'_>) -> Option<bool> {
    let bare = |pattern: SyntaxNode<'_>| {
        ctor_of(body, pattern).filter(|_| pattern.children().count() == 1)
    };
    let (a, b) = (bare(first), bare(second));
    if a == Some(builtin::TRUE) && (b == Some(builtin::FALSE) || second.kind() == K::WILDCARD_PAT) {
        Some(true)
    } else if a == Some(builtin::FALSE) && b == Some(builtin::TRUE) {
        Some(false)
    } else {
        None
    }
}

/// The definition a constructor pattern's head resolves to.
fn ctor_of(body: &BodyRes, pattern: SyntaxNode<'_>) -> Option<DefId> {
    if pattern.kind() != K::CTOR_PAT {
        return None;
    }
    let path = pattern.first_child_of_kind(K::PATH)?;
    match body.paths.get(&path.id())? {
        Res::Def(def) => Some(*def),
        Res::Local(_) | Res::Module(_) | Res::TyParam(_) | Res::SelfTy | Res::Err => None,
    }
}

/// The type of `ctor` when it is a constructor, from the module's own
/// resolution or the interfaces its check read (D-246).
fn type_of_ctor(view: ModuleView<'_>, ctor: DefId) -> Option<DefIndex> {
    let (kind, parent) = if ctor.module == view.id() {
        let item = view.resolved()?.item(ctor.index)?;
        (item.kind, item.parent)
    } else {
        let item = view.dep_view().item(ctor)?;
        (item.kind, item.parent)
    };
    (kind == DefKind::Ctor).then_some(parent).flatten()
}

/// D-2164's syntactic test: two constructor patterns whose heads resolve
/// to different constructors of one type, or two list patterns of which
/// one has no element and the other at least one. An or-pattern, a
/// literal, an `as` or parentheses at the top prove nothing.
fn disjoint(
    view: ModuleView<'_>,
    body: &BodyRes,
    first: SyntaxNode<'_>,
    second: SyntaxNode<'_>,
) -> bool {
    if first.kind() == K::LIST_PAT && second.kind() == K::LIST_PAT {
        let empty = |list: SyntaxNode<'_>| list.children().next().is_none();
        let element = |list: SyntaxNode<'_>| list.children().any(|item| item.kind() != K::REST_PAT);
        return (empty(first) && element(second)) || (empty(second) && element(first));
    }
    let (Some(a), Some(b)) = (ctor_of(body, first), ctor_of(body, second)) else {
        return false;
    };
    let (Some(of_a), Some(of_b)) = (type_of_ctor(view, a), type_of_ctor(view, b)) else {
        return false;
    };
    a != b && a.module == b.module && of_a == of_b
}

/// Whether `pattern` binds a name, by the body's resolution: an
/// `IDENT_PAT`, an `AS_PAT`, a `REST_PAT` with a name or a punned
/// `FIELD_PAT` in it.
fn binds(body: &BodyRes, pattern: SyntaxNode<'_>) -> bool {
    pattern
        .descendants()
        .any(|node| body.bindings.contains_key(&node.id()))
}

/// Whether `pattern` is irrefutable by spec §6.1's syntactic list (D-509),
/// so a `let guard` of it would be W0008 (D-1341): `_` and a binding; a
/// constructor of a type with exactly one constructor, its fields
/// irrefutable; a tuple of irrefutable patterns; `[..]` and `[..rest]`;
/// an or-pattern with an irrefutable alternative; `p as x` and `(p)` with
/// `p` irrefutable. `_`, a binding, and a pattern it cannot read fall to
/// the last arm: irrefutable, so the rewrite is not offered.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn irrefutable(view: ModuleView<'_>, body: &BodyRes, pattern: SyntaxNode<'_>) -> bool {
    let each = |node: SyntaxNode<'_>| irrefutable(view, body, node);
    match pattern.kind() {
        K::LITERAL_PAT => false,
        K::TUPLE_PAT => pattern.children().all(each),
        K::OR_PAT => pattern.children().any(each),
        K::AS_PAT | K::PAREN_PAT => pattern.first_child().is_none_or(each),
        K::LIST_PAT => {
            let mut items = pattern.children();
            items.next().is_some_and(|item| item.kind() == K::REST_PAT) && items.next().is_none()
        }
        K::CTOR_PAT => {
            let Some(ty) = ctor_of(body, pattern).and_then(|ctor| {
                let ty = type_of_ctor(view, ctor)?;
                Some((ctor, ty))
            }) else {
                return true;
            };
            one_ctor(view, ty.0, ty.1) && fields(pattern).all(each)
        }
        // `_`, a binding, and any kind it cannot read.
        _ => true,
    }
}

/// Whether the type `ty` of `ctor`'s module has exactly one constructor.
fn one_ctor(view: ModuleView<'_>, ctor: DefId, ty: DefIndex) -> bool {
    let ctors = if ctor.module == view.id() {
        view.resolved().map_or(0, |resolved| {
            resolved
                .items
                .iter()
                .filter(|item| item.kind == DefKind::Ctor && item.parent == Some(ty))
                .count()
        })
    } else {
        view.dep_view().get(ctor.module).map_or(0, |iface| {
            iface
                .items
                .iter()
                .filter(|item| item.kind == DefKind::Ctor && item.parent == Some(ty))
                .count()
        })
    };
    ctors == 1
}

/// The patterns of a constructor pattern's fields: its positional
/// patterns, and each field pattern's own pattern, a punned one a binding
/// and so none here.
fn fields<'t>(pattern: SyntaxNode<'t>) -> impl Iterator<Item = SyntaxNode<'t>> + 't {
    let lists = pattern
        .children()
        .filter(|list| matches!(list.kind(), K::POS_PAT_LIST | K::FIELD_PAT_LIST));
    lists.flat_map(|list| {
        list.children().flat_map(|item| {
            let own: Vec<SyntaxNode<'t>> = if item.kind() == K::FIELD_PAT {
                item.children().collect()
            } else if item.kind() == K::REST_PAT {
                Vec::new()
            } else {
                vec![item]
            };
            own
        })
    })
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
