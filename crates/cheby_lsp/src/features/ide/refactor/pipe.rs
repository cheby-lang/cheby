//! Call and pipe (X §6.7): call to pipe, calls to pipeline, stage to call
//! and pipeline to calls (D-498, D-2157, D-2159 to D-2162).
//!
//! **Call to pipe**, "Rewrite as a pipe", on a call candidate (D-2157)
//! with no `_` among its arguments, whose pipe needs no parentheses
//! where it stands (D-2160): not an operand of an operator that binds as
//! tightly as `|>` or more, other than the left side of a `|>`, not a
//! prefix operand, a callee or a field receiver, and not the call after
//! `<-` of a `use` (R-7). The piped argument is the selected one, else
//! the first (P-2). D-498 decides the order: a path callee with the first
//! argument piped moves nothing; otherwise the piped argument must be
//! pure, or the callee and every argument before it. One argument and a
//! path callee give `x |> f`; one argument and another callee give
//! `x |> (callee)`, only for a pure `x`, a pure callee not being enough
//! (D-2176); any other call gives `x |> f(…, _, …)`. **Calls to pipeline**, "Rewrite as a pipeline",
//! repeats call to pipe on the first argument while each step is allowed,
//! and is offered where it takes two steps or more, since one step is call
//! to pipe itself (D-2175). Neither pipes a call whose callee resolves to a
//! function with `@std_initializer`, such as `context::key`: its call must
//! be a constant's whole initializer (E0080), which the interface tells
//! (D-2174).
//!
//! **Stage to call**, "Rewrite as a call", and **pipeline to calls**,
//! "Rewrite as calls", on a pipe candidate: each stage they turn into a
//! call follows D-498's rows. A path right side always; `f(a, _)` when the
//! left side is pure, or `f` and every argument before the hole are, so
//! a hole in the first position on a callee that is not a path needs the
//! left side or the callee pure, such as `(add)` or a closure literal,
//! and gets nothing only when neither is (D-1401, D-2176); any other
//! right side, such as `(mk(c))`, when the left side or the right side is
//! pure; a call with no hole (E0028) gets nothing. Stage to call turns the
//! chosen stage and every stage to its left into nested calls,
//! `f(g(a)) |> h`, and is not offered on the last stage, where pipeline to
//! calls is the one entry (D-2162). Pipeline to calls is not offered where
//! the outermost pipe is the right side of a `use`, which calls what the
//! pipe gives with the callback, while a call there would take the callback
//! as its last argument (spec §5.10); stage to call on a stage that is not
//! the last stays, since a pipe is left after `<-` (D-2175). Neither is
//! offered where the text it writes carries a W0015 that the text before
//! did not: at listing, by the enclosing statement parsed alone; at
//! resolve, by the whole file (D-2161, G2 plan §1.8).
//!
//! The kept slices are the callee, each argument, and each stage's left
//! and right sides, a right side with a hole kept around it. An argument
//! keeps a comment that follows it on its line, after its comma or not,
//! which `render` follows with a line break (R-2). A left side in
//! parentheses becomes an argument without them. Every other comment in
//! the replaced range drops, so the offer goes out `disabled` (D-1401,
//! D-1690).
//!
//! Listing builds no text and reparses nothing but D-2161's statement,
//! which it parses once per pipeline and once per offer rewritten.
//! Resolve decides the parentheses of call to pipe by reparsing (G2 plan
//! §1.7): the written pipe must parse as a pipe whose left side is the
//! piped argument, with parentheses around that argument where it does
//! not, and a pipe that would need parentheses around itself is refused,
//! since D-2160's test should have left its call out (P-11).

use std::cell::OnceCell;
use std::sync::Arc;

use cheby_driver::analysis::{BodyRes, ItemSig, ModuleView, Res, TextRange, TextSize};
use cheby_syntax::ast::{AstNode, BinExpr, BinOp};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken, SyntaxTree};

use super::{Candidates, Offer, RefactorCx, RefactorOp, gone, is_pipe, is_pure, outermost};
use crate::features::ide::Refusal;
use crate::features::ide::actions::ESCAPE_UNIT_LIMIT;
use crate::features::ide::rewrite::{
    Piece, Replacement, applied, drops_comment, nested_calls, render,
};

/// Call to pipe's title (D-2159).
const TO_PIPE: &str = "Rewrite as a pipe";
/// Calls to pipeline's title (D-2159).
const TO_PIPELINE: &str = "Rewrite as a pipeline";
/// Stage to call's title (D-2159, D-2162).
const TO_CALL: &str = "Rewrite as a call";
/// Pipeline to calls' title (D-2159).
const TO_CALLS: &str = "Rewrite as calls";

/// The offers at `at` (G2-Q9, D-2157), built from the tree, the facts and
/// the resolution, with no text and no reparse but D-2161's statement (G2
/// plan §1.8).
pub(crate) fn offers(cx: &RefactorCx<'_>, at: &Candidates<'_>) -> Vec<Offer> {
    let mut out = Vec::new();
    if let Some(call) = at.call {
        call_offers(cx, call, at.argument, &mut out);
    }
    if let Some(pipe) = at.pipe {
        pipe_offers(cx, pipe, &mut out);
    }
    out
}

/// Call to pipe and calls to pipeline at `call`, piping `argument` when a
/// selection picked one, else the first.
fn call_offers(
    cx: &RefactorCx<'_>,
    call: SyntaxNode<'_>,
    argument: Option<SyntaxNode<'_>>,
    out: &mut Vec<Offer>,
) {
    let index = match argument {
        Some(argument) => {
            let Some(index) = call
                .first_child_of_kind(K::ARG_LIST)
                .and_then(|list| list.children().position(|arg| arg == argument))
            else {
                return;
            };
            index
        }
        None => 0,
    };
    let pure = Pure::at(cx, call);
    let at = call.text_range().start();
    if let (Some(plan), Ok(arg)) = (to_pipe(&pure, call, index), u32::try_from(index)) {
        out.push(Offer {
            op: RefactorOp::CallToPipe { arg },
            at,
            title: TO_PIPE.to_owned(),
            drops_comment: plan.drops_comment(cx.tree),
        });
    }
    if index == 0
        && let Some(plan) = to_pipeline(&pure, call)
    {
        out.push(Offer {
            op: RefactorOp::CallsToPipeline,
            at,
            title: TO_PIPELINE.to_owned(),
            drops_comment: plan.drops_comment(cx.tree),
        });
    }
}

/// Stage to call and pipeline to calls at `candidate`, the pipe whose right
/// side is the stage the cursor touches.
fn pipe_offers(cx: &RefactorCx<'_>, candidate: SyntaxNode<'_>, out: &mut Vec<Offer>) {
    let top = outermost(candidate);
    let Some(line) = pipeline(top) else {
        return;
    };
    let Some(stage) = line.stages.iter().position(|s| s.pipe == candidate) else {
        return;
    };
    let Some(last) = line.stages.len().checked_sub(1) else {
        return;
    };
    let pure = Pure::at(cx, top);
    let at = top.text_range().start();
    // Parsed at the first offer that needs it, once for both (G2 plan §1.8).
    let statement = OnceCell::new();
    let mut offer = |op: RefactorOp, upto: usize, title: &str| {
        let Some(r) = to_calls(&pure, &line, upto) else {
            return;
        };
        let deeper = statement
            .get_or_init(|| Statement::of(cx.tree, top))
            .as_ref()
            .is_none_or(|s| s.nests_deeper(cx.tree, &r));
        if deeper {
            return;
        }
        out.push(Offer {
            op,
            at,
            title: title.to_owned(),
            drops_comment: drops(cx.tree, &r),
        });
    };
    // D-2162: not on the last stage, where "Rewrite as calls" is the one
    // entry.
    if stage < last
        && let Ok(index) = u32::try_from(stage)
    {
        offer(RefactorOp::StageToCall { stage: index }, stage, TO_CALL);
    }
    if !use_rhs(top) {
        offer(RefactorOp::PipelineToCalls, last, TO_CALLS);
    }
}

/// Whether `top`, a pipeline's outermost pipe, is the right side of a
/// `use`, after its `<-`: `use` calls what the pipe gives with the
/// callback, so a call written there would take the callback as its last
/// argument and change the meaning (spec §5.10, D-2175).
fn use_rhs(top: SyntaxNode<'_>) -> bool {
    top.parent()
        .filter(|parent| parent.kind() == K::USE_STMT)
        .and_then(|parent| parent.first_token_of_kind(K::LEFT_ARROW))
        .is_some_and(|arrow| arrow.text_range().end() <= top.text_range().start())
}

/// The replacements of `op` at `node`, read from `op` alone (P-2): the
/// outermost call at the op's start for a call op, the pipeline's
/// outermost pipe for a pipe op (L-4). What listing would not offer is a
/// [`Refusal`], the last stage's stage to call among it (D-2162).
///
/// # Errors
///
/// A [`Refusal`] when `op` cannot be written at `node`, or when the
/// pipe it writes would need parentheses around itself (P-11).
pub(crate) fn write(
    cx: &RefactorCx<'_>,
    op: RefactorOp,
    node: SyntaxNode<'_>,
) -> Result<Vec<Replacement>, Refusal> {
    let pure = Pure::at(cx, node);
    let replacement = match op {
        RefactorOp::CallToPipe { arg } => {
            let index = usize::try_from(arg).map_err(|_| gone())?;
            let plan = to_pipe(&pure, node, index).ok_or_else(gone)?;
            parenthesized(cx.tree, &plan)?
        }
        RefactorOp::CallsToPipeline => {
            let plan = to_pipeline(&pure, node).ok_or_else(gone)?;
            parenthesized(cx.tree, &plan)?
        }
        RefactorOp::StageToCall { stage } => {
            let line = pipeline(node).ok_or_else(gone)?;
            let stage = usize::try_from(stage).map_err(|_| gone())?;
            let next = stage.checked_add(1).ok_or_else(gone)?;
            if next >= line.stages.len() {
                return Err(gone());
            }
            to_calls(&pure, &line, stage).ok_or_else(gone)?
        }
        RefactorOp::PipelineToCalls => {
            if use_rhs(node) {
                return Err(gone());
            }
            let line = pipeline(node).ok_or_else(gone)?;
            let last = line.stages.len().checked_sub(1).ok_or_else(gone)?;
            to_calls(&pure, &line, last).ok_or_else(gone)?
        }
        RefactorOp::UseToCallback
        | RefactorOp::CallbackToUse
        | RefactorOp::CaseToGuard
        | RefactorOp::GuardToCase
        | RefactorOp::CaseToSubjectless
        | RefactorOp::SubjectlessToCase
        | RefactorOp::AnnotateBinding
        | RefactorOp::AnnotateResult
        | RefactorOp::ExtractLet { .. }
        | RefactorOp::ExtractFunction { .. }
        | RefactorOp::InlineLet
        | RefactorOp::PromoteLocalFn => return Err(gone()),
    };
    Ok(vec![replacement])
}

/// D-498's test in one construct's body: every path impure outside a
/// body.
struct Pure<'a> {
    /// The module.
    view: ModuleView<'a>,
    /// The body's resolution.
    body: Option<&'a BodyRes>,
}

impl<'a> Pure<'a> {
    /// The test in the body that holds `node`, the construct.
    fn at(cx: &RefactorCx<'a>, node: SyntaxNode<'_>) -> Self {
        Self {
            view: cx.fix.view,
            body: cx.body(node),
        }
    }

    /// Whether `expr` is pure (X §6.7, R-25).
    fn of(&self, expr: SyntaxNode<'_>) -> bool {
        match self.body {
            Some(body) => is_pure(self.view, body, expr),
            None => is_pure(self.view, &BodyRes::default(), expr),
        }
    }

    /// Whether `callee`, a path or one in parentheses, resolves to a
    /// function with `@std_initializer`, read from the interface of its
    /// module (D-246): its call must be a constant's whole initializer
    /// (E0080), so no pipe may take it (D-2174). `false` outside a body,
    /// where no path resolves.
    fn std_initializer(&self, callee: SyntaxNode<'_>) -> bool {
        let mut callee = callee;
        while callee.kind() == K::PAREN_EXPR {
            let Some(inner) = callee.first_child() else {
                return false;
            };
            callee = inner;
        }
        let res = callee
            .first_child_of_kind(K::PATH)
            .filter(|_| callee.kind() == K::PATH_EXPR)
            .and_then(|path| self.body?.paths.get(&path.id()));
        let Some(&Res::Def(def)) = res else {
            return false;
        };
        let item = if def.module == self.view.id() {
            self.view
                .interface()
                .and_then(|iface| iface.item(def.index))
        } else {
            self.view.dep_view().item(def)
        };
        item.is_some_and(|item| matches!(&item.sig, ItemSig::Fn(sig) if sig.initializer.is_some()))
    }
}

/// A call's callee and arguments, holes included.
struct CallParts<'t> {
    /// The callee.
    callee: SyntaxNode<'t>,
    /// The arguments, in order.
    args: Vec<SyntaxNode<'t>>,
}

/// The parts of `call`, a `CALL_EXPR`.
fn call_parts(call: SyntaxNode<'_>) -> Option<CallParts<'_>> {
    if call.kind() != K::CALL_EXPR {
        return None;
    }
    let callee = call.first_child().filter(|c| c.kind() != K::ARG_LIST)?;
    let list = call.first_child_of_kind(K::ARG_LIST)?;
    Some(CallParts {
        callee,
        args: list.children().collect(),
    })
}

/// What call to pipe writes: `piped`, then each right side, the innermost
/// first, each after a `|>`.
struct ToPipe<'t> {
    /// The call replaced, the outermost.
    call: SyntaxNode<'t>,
    /// The argument that becomes the pipeline's head.
    piped: SyntaxNode<'t>,
    /// Each stage's right side.
    stages: Vec<Vec<Piece>>,
}

impl ToPipe<'_> {
    /// The replacement, with parentheses around the head or not.
    fn replacement(&self, parens: bool) -> Replacement {
        let head = kept_with_comment(self.piped);
        let mut pieces = Vec::new();
        if parens {
            pieces.push(written("("));
            pieces.extend(head);
            pieces.push(written(")"));
        } else {
            pieces.extend(head);
        }
        for stage in &self.stages {
            pieces.push(written(" |> "));
            pieces.extend(stage.iter().cloned());
        }
        Replacement {
            range: self.call.text_range(),
            pieces,
        }
    }

    /// Whether a comment in the call lies in no kept slice (G2 plan §1.8).
    fn drops_comment(&self, tree: &SyntaxTree) -> bool {
        drops(tree, &self.replacement(false))
    }
}

/// A written piece.
fn written(text: &str) -> Piece {
    Piece::Written(text.to_owned())
}

/// Whether a comment that `r` replaces lies in none of its kept slices.
fn drops(tree: &SyntaxTree, r: &Replacement) -> bool {
    let kept: Vec<TextRange> = r
        .pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Kept(range) => Some(*range),
            Piece::Written(_) => None,
        })
        .collect();
    drops_comment(tree, r.range, &kept)
}

/// The kept pieces of `node`, an argument: its range, and a comment that
/// follows it on its line, after its comma or not, so that the comment
/// moves with it and `render` writes a line break after it (R-2).
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn kept_with_comment(node: SyntaxNode<'_>) -> Vec<Piece> {
    let range = node.text_range();
    let mut comma = false;
    let mut at = node.last_token().and_then(SyntaxToken::next_token);
    while let Some(token) = at {
        match token.kind() {
            K::WHITESPACE => {}
            K::COMMA if !comma => comma = true,
            K::COMMENT => {
                let comment = token.text_range();
                return if comma {
                    vec![Piece::Kept(range), written(" "), Piece::Kept(comment)]
                } else {
                    vec![Piece::Kept(TextRange::new(range.start(), comment.end()))]
                };
            }
            _ => break,
        }
        at = token.next_token();
    }
    vec![Piece::Kept(range)]
}

/// Call to pipe of argument `index` of `call`, where its pipe fits
/// (D-2160).
fn to_pipe<'t>(pure: &Pure<'_>, call: SyntaxNode<'t>, index: usize) -> Option<ToPipe<'t>> {
    if !pipe_fits(call) {
        return None;
    }
    let (piped, stage) = step(pure, call, index)?;
    Some(ToPipe {
        call,
        piped,
        stages: vec![stage],
    })
}

/// Calls to pipeline at `call`: call to pipe on the first argument, again
/// on the first argument of the call it pipes while each step is
/// allowed, where that takes two steps or more.
fn to_pipeline<'t>(pure: &Pure<'_>, call: SyntaxNode<'t>) -> Option<ToPipe<'t>> {
    if !pipe_fits(call) {
        return None;
    }
    let (mut piped, first) = step(pure, call, 0)?;
    let mut stages = vec![first];
    while let Some((inner, stage)) = step(pure, piped, 0) {
        stages.push(stage);
        piped = inner;
    }
    if stages.len() < 2 {
        return None;
    }
    stages.reverse();
    Some(ToPipe {
        call,
        piped,
        stages,
    })
}

/// One step of call to pipe: argument `index` of `call`, and the right side
/// it leaves, when D-498 allows it and the callee has no `@std_initializer`
/// (D-2174): no hole in the call; a path callee with the first argument
/// piped, which moves nothing; else a pure argument, or a pure callee and
/// pure arguments before it. One argument and a callee that is not a path
/// need a pure argument, a pure callee not being enough (D-2176).
fn step<'t>(
    pure: &Pure<'_>,
    call: SyntaxNode<'t>,
    index: usize,
) -> Option<(SyntaxNode<'t>, Vec<Piece>)> {
    let parts = call_parts(call)?;
    if parts.args.iter().any(|arg| arg.kind() == K::HOLE) || pure.std_initializer(parts.callee) {
        return None;
    }
    let piped = *parts.args.get(index)?;
    let path = parts.callee.kind() == K::PATH_EXPR;
    let single = parts.args.len() == 1;
    let allowed = if single && !path {
        pure.of(piped)
    } else {
        (index == 0 && path)
            || pure.of(piped)
            || (pure.of(parts.callee) && parts.args.iter().take(index).all(|arg| pure.of(*arg)))
    };
    if !allowed {
        return None;
    }
    let callee = Piece::Kept(parts.callee.text_range());
    let rhs = if single && (path || parts.callee.kind() == K::PAREN_EXPR) {
        vec![callee]
    } else if single {
        vec![written("("), callee, written(")")]
    } else {
        let mut out = vec![callee, written("(")];
        for (n, arg) in parts.args.iter().enumerate() {
            if n > 0 {
                out.push(written(", "));
            }
            if n == index {
                out.push(written("_"));
            } else {
                out.extend(kept_with_comment(*arg));
            }
        }
        out.push(written(")"));
        out
    };
    Some((piped, rhs))
}

/// Whether the pipe that call to pipe writes in place of `call` needs no
/// parentheses (D-2160), and `call` is neither a pipe's right side nor the
/// call after a `use`'s `<-` (R-7). Listing's syntactic test, on the call's
/// parent.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn pipe_fits(call: SyntaxNode<'_>) -> bool {
    let Some(parent) = call.parent() else {
        return true;
    };
    match parent.kind() {
        K::BIN_EXPR => {
            let Some(bin) = BinExpr::cast(parent) else {
                return false;
            };
            match bin.op() {
                Some(BinOp::Pipe) => bin.lhs().is_some_and(|lhs| lhs.syntax() == call),
                Some(op) => op.precedence() < BinOp::Pipe.precedence(),
                None => false,
            }
        }
        K::PREFIX_EXPR | K::CALL_EXPR | K::FIELD_EXPR | K::USE_STMT => false,
        _ => true,
    }
}

/// The replacement of `plan` as resolve writes it (G2 plan §1.7): the
/// written pipe must parse as pipes over the piped argument, first with no
/// parentheses, then with parentheses around that argument.
///
/// # Errors
///
/// A [`Refusal`] when neither parses so: the pipe would need parentheses
/// around itself, where D-2160 leaves its call out (P-11).
fn parenthesized(tree: &SyntaxTree, plan: &ToPipe<'_>) -> Result<Replacement, Refusal> {
    let text = tree.text();
    for parens in [false, true] {
        let r = plan.replacement(parens);
        let out = render(text, tree, &r);
        let Some(new) = applied(text, &[(r.range, out.text.clone())]) else {
            continue;
        };
        let parsed = cheby_syntax::parse(tree.file(), Arc::from(new.as_str()));
        if parsed.errors().is_empty() && pipes_over(parsed.tree(), &r, &out.text, plan, parens) {
            return Ok(r);
        }
    }
    Err(Refusal(
        "the rewrite would need parentheses around the pipe".to_owned(),
    ))
}

/// Whether `tree`, the text with `r` written as `out`, holds at `r`'s
/// start a pipe that ends where `out`'s code ends, whose left sides, one per
/// stage of `plan`, lead down to the piped argument, in parentheses when
/// `parens` holds.
fn pipes_over(
    tree: &SyntaxTree,
    r: &Replacement,
    out: &str,
    plan: &ToPipe<'_>,
    parens: bool,
) -> bool {
    let start = r.range.start();
    let Some(end) = TextSize::try_from(out.trim_end().len())
        .ok()
        .and_then(|len| start.checked_add(len))
    else {
        return false;
    };
    let Some(token) = tree.root().token_at_offset(start) else {
        return false;
    };
    let Some(mut node) = token
        .parent()
        .into_iter()
        .flat_map(SyntaxNode::ancestors)
        .take_while(|n| n.text_range().start() == start && n.text_range().end() <= end)
        .filter(|&n| n.text_range().end() == end && is_pipe(n))
        .last()
    else {
        return false;
    };
    for _ in &plan.stages {
        let lhs = BinExpr::cast(node)
            .filter(|_| is_pipe(node))
            .and_then(BinExpr::lhs);
        let Some(lhs) = lhs else {
            return false;
        };
        node = lhs.syntax();
    }
    let piped = plan.piped.text();
    if parens {
        node.kind() == K::PAREN_EXPR
            && node
                .first_child()
                .is_some_and(|inner| inner.text() == piped)
    } else {
        node.text_range().start() == start && node.text() == piped
    }
}

/// One stage of a pipeline: the pipe whose right side it is.
struct Stage<'t> {
    /// The pipe.
    pipe: SyntaxNode<'t>,
    /// Its right side.
    rhs: SyntaxNode<'t>,
}

/// A pipeline: its head and its stages, the first first.
struct Pipeline<'t> {
    /// The left side of the first stage.
    head: SyntaxNode<'t>,
    /// The stages.
    stages: Vec<Stage<'t>>,
}

/// The pipeline whose outermost pipe is `top`.
fn pipeline(top: SyntaxNode<'_>) -> Option<Pipeline<'_>> {
    let mut stages = Vec::new();
    let mut node = top;
    while is_pipe(node) {
        let bin = BinExpr::cast(node)?;
        stages.push(Stage {
            pipe: node,
            rhs: bin.rhs()?.syntax(),
        });
        node = bin.lhs()?.syntax();
    }
    if stages.is_empty() {
        return None;
    }
    stages.reverse();
    Some(Pipeline { head: node, stages })
}

/// Stages 0 to `upto` of `line` as nested calls, in place of the pipe whose
/// right side is stage `upto`, when D-498 allows each.
fn to_calls(pure: &Pure<'_>, line: &Pipeline<'_>, upto: usize) -> Option<Replacement> {
    // A left side in parentheses becomes an argument without them.
    let head = if line.head.kind() == K::PAREN_EXPR {
        line.head.first_child().unwrap_or(line.head)
    } else {
        line.head
    };
    let mut inner = vec![Piece::Kept(head.text_range())];
    let mut inner_pure = pure.of(line.head);
    let mut replaced = None;
    for stage in line.stages.iter().take(upto.checked_add(1)?) {
        inner = stage_call(pure, inner_pure, stage.rhs, inner)?;
        inner_pure = false;
        replaced = Some(stage.pipe.text_range());
    }
    Some(Replacement {
        range: replaced?,
        pieces: inner,
    })
}

/// The call that stage `rhs` makes of `inner`, its left side, pure or not,
/// when D-498 allows it.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn stage_call(
    pure: &Pure<'_>,
    inner_pure: bool,
    rhs: SyntaxNode<'_>,
    inner: Vec<Piece>,
) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    match rhs.kind() {
        K::PATH_EXPR => {
            out.push(Piece::Kept(rhs.text_range()));
            out.push(written("("));
            out.extend(inner);
            out.push(written(")"));
        }
        K::CALL_EXPR => {
            let parts = call_parts(rhs)?;
            let mut holes = parts
                .args
                .iter()
                .enumerate()
                .filter(|(_, arg)| arg.kind() == K::HOLE);
            let (index, hole) = holes.next()?;
            if holes.next().is_some() {
                return None;
            }
            let allowed = (index == 0 && parts.callee.kind() == K::PATH_EXPR)
                || inner_pure
                || (pure.of(parts.callee)
                    && parts.args.iter().take(index).all(|arg| pure.of(*arg)));
            if !allowed {
                return None;
            }
            let (start, end) = (rhs.text_range(), hole.text_range());
            out.push(Piece::Kept(TextRange::new(start.start(), end.start())));
            out.extend(inner);
            out.push(Piece::Kept(TextRange::new(end.end(), start.end())));
        }
        _ => {
            if !(inner_pure || pure.of(rhs)) {
                return None;
            }
            if rhs.kind() == K::PAREN_EXPR {
                out.push(Piece::Kept(rhs.text_range()));
            } else {
                out.extend([written("("), Piece::Kept(rhs.text_range()), written(")")]);
            }
            out.push(written("("));
            out.extend(inner);
            out.push(written(")"));
        }
    }
    Some(out)
}

/// The statement around a pipeline, parsed alone once for D-2161's check
/// at listing (G2 plan §1.8): the statement, or the item outside a block,
/// in a function's block for a statement, as `escape_breaks` parses one.
/// A block, a closure or a `case` starts D-1954's count again, so the
/// statement holds every level that counts.
struct Statement<'t> {
    /// The statement, or the item.
    unit: SyntaxNode<'t>,
    /// Whether it is a statement of a block.
    in_block: bool,
    /// Its W0015 count as it stands.
    before: usize,
}

impl<'t> Statement<'t> {
    /// The statement around `top`, a pipeline's outermost pipe. `None`,
    /// so no offer, for a statement longer than `ESCAPE_UNIT_LIMIT`
    /// (D-1742) or one that does not parse alone.
    fn of(tree: &'t SyntaxTree, top: SyntaxNode<'t>) -> Option<Self> {
        let unit = top.ancestors().find(|node| {
            node.parent()
                .is_none_or(|parent| matches!(parent.kind(), K::BLOCK | K::SOURCE_FILE))
        })?;
        let text = unit.text_range().slice(tree.text())?;
        if text.len() > ESCAPE_UNIT_LIMIT {
            return None;
        }
        let in_block = unit.parent().is_some_and(|p| p.kind() == K::BLOCK);
        let before = nested_alone(tree, in_block, text)?;
        Some(Self {
            unit,
            in_block,
            before,
        })
    }

    /// Whether `r`, which rewrites part of the pipeline, writes a W0015
    /// that the statement did not have (D-1954, D-2161). `true` when the
    /// rewritten statement does not parse alone.
    fn nests_deeper(&self, tree: &SyntaxTree, r: &Replacement) -> bool {
        let place = self.unit.text_range();
        let Some(text) = place.slice(tree.text()) else {
            return true;
        };
        if !place.contains_range(r.range) {
            return true;
        }
        let (Some(start), Some(end)) = (
            r.range.start().checked_sub(place.start()),
            r.range.end().checked_sub(place.start()),
        ) else {
            return true;
        };
        let rendered = render(tree.text(), tree, r).text;
        let Some(after) = applied(text, &[(TextRange::new(start, end), rendered)]) else {
            return true;
        };
        nested_alone(tree, self.in_block, &after).is_none_or(|count| count > self.before)
    }
}

/// The W0015 count of `unit`, a statement's text in a function's block
/// when `in_block` holds, else an item's, parsed alone; `None` when it
/// does not parse.
fn nested_alone(tree: &SyntaxTree, in_block: bool, unit: &str) -> Option<usize> {
    let text = if in_block {
        format!("fn f() {{\n{unit}\n}}\n")
    } else {
        unit.to_owned()
    };
    let parsed = cheby_syntax::parse(tree.file(), Arc::from(text));
    parsed
        .errors()
        .is_empty()
        .then(|| nested_calls(parsed.tree()))
}

#[cfg(test)]
#[path = "pipe_tests.rs"]
mod tests;
