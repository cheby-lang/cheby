//! `use` and callback (X §6.7, spec §5.10): "Rewrite with a callback"
//! turns a `use` and the rest of its block into a call whose last argument
//! is a closure, and "Rewrite with `use`" does the reverse (D-2159).
//!
//! `use p1, p2 <- f(a)` and the rest `R` of its block become
//! `f(a, fn(p1, p2) {R})`, which §5.10 defines the `use` to mean, so the
//! two always agree. A path on the right, `use p <- f`, becomes
//! `f(fn(p) {R})`; no binder gives `fn() {R}`, and no rest `fn(p) {}`.
//! A right side that is neither a call with no `_` nor a path is not
//! offered: §5.10 calls any other value with the callback alone, a form X
//! §6.7 leaves out (D-2176).
//!
//! The reverse is offered on a call that is the last statement of its
//! block, with no `_` among its arguments, whose last argument is a
//! closure with no return annotation, which a `use` has no place for. It
//! writes `use p1, p2 <- f(a)`, `use p <- f` when the closure was the
//! only argument, which needs a path callee, since `use p <- g()` would
//! call `g` with the callback (D-2176); then the closure's statements, which the
//! formatter moves one level out.
//!
//! Everything the user wrote moves as kept slices (G2 plan §1.7): the
//! callee, each other argument, each binder or parameter with its
//! annotation, and the rest or the body, comments included. A comment
//! anywhere else in the replaced text, such as after a binder's comma,
//! after `<-`, or between the closure's `}` and the call's `)`, would be
//! lost, so the action is offered `disabled` (D-1401, D-1690).

use cheby_driver::analysis::TextRange;
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

use super::{Candidates, Offer, RefactorCx, RefactorOp, gone, last_in_block};
use crate::features::ide::Refusal;
use crate::features::ide::rewrite::{Piece, Replacement, drops_comment, indentation};

/// "Rewrite with a callback" (D-2159).
pub(crate) const TO_CALLBACK: &str = "Rewrite with a callback";

/// "Rewrite with `use`" (D-2159).
pub(crate) const TO_USE: &str = "Rewrite with `use`";

/// The offers at `at` (G2-Q9, D-2157), built from the tree alone, with no
/// text and no reparse (G2 plan §1.8): "Rewrite with a callback" on the
/// `use` whose keyword line the cursor touches, and "Rewrite with `use`"
/// on the call whose callee, parentheses or commas it touches.
pub(crate) fn offers(cx: &RefactorCx<'_>, at: &Candidates<'_>) -> Vec<Offer> {
    let mut out = Vec::new();
    if let Some(node) = at.use_stmt
        && let Some(plan) = UsePlan::of(node)
    {
        out.push(Offer {
            op: RefactorOp::UseToCallback,
            at: node.text_range().start(),
            title: TO_CALLBACK.to_owned(),
            drops_comment: drops_comment(cx.tree, plan.replaced(), &plan.kept()),
        });
    }
    if let Some(node) = at.call
        && let Some(plan) = CallbackPlan::of(node)
    {
        out.push(Offer {
            op: RefactorOp::CallbackToUse,
            at: node.text_range().start(),
            title: TO_USE.to_owned(),
            drops_comment: drops_comment(cx.tree, plan.replaced(), &plan.kept()),
        });
    }
    out
}

/// The replacements of `op` at `node`, read from `op` alone (P-2): the
/// `USE_STMT` for "Rewrite with a callback", the `CALL_EXPR` for
/// "Rewrite with `use`".
///
/// # Errors
///
/// A [`Refusal`] when `op` is not this module's, or `node` is not a
/// construct it is offered on.
pub(crate) fn write(
    cx: &RefactorCx<'_>,
    op: RefactorOp,
    node: SyntaxNode<'_>,
) -> Result<Vec<Replacement>, Refusal> {
    let replacement = match op {
        RefactorOp::UseToCallback => {
            let indent = indentation(cx.fix.text, node.text_range().start());
            UsePlan::of(node).map(|plan| plan.write(indent))
        }
        RefactorOp::CallbackToUse => CallbackPlan::of(node).map(|plan| plan.write()),
        RefactorOp::CallToPipe { .. }
        | RefactorOp::CallsToPipeline
        | RefactorOp::StageToCall { .. }
        | RefactorOp::PipelineToCalls
        | RefactorOp::CaseToGuard
        | RefactorOp::GuardToCase
        | RefactorOp::CaseToSubjectless
        | RefactorOp::SubjectlessToCase
        | RefactorOp::AnnotateBinding
        | RefactorOp::AnnotateResult
        | RefactorOp::ExtractLet { .. }
        | RefactorOp::ExtractFunction { .. }
        | RefactorOp::InlineLet
        | RefactorOp::PromoteLocalFn => None,
    };
    replacement.map(|r| vec![r]).ok_or_else(gone)
}

/// What "Rewrite with a callback" moves: the pieces of a `use` and the
/// rest of its block.
struct UsePlan {
    /// The `USE_STMT`'s range.
    stmt: TextRange,
    /// Each binder with its annotation.
    binders: Vec<TextRange>,
    /// The function called: the right side's callee, or the right side
    /// when it is a path.
    callee: TextRange,
    /// The arguments of the right side, a call.
    args: Vec<TextRange>,
    /// The rest of the block: from right after the `use` to its last
    /// token that is not white space or a line break, comments included.
    /// `None` when nothing but white space follows the `use`.
    rest: Option<TextRange>,
}

impl UsePlan {
    /// The plan of `node`, a `USE_STMT` in a block whose right side is a
    /// call with no `_` or a path (X §6.7).
    fn of(node: SyntaxNode<'_>) -> Option<Self> {
        if node.kind() != K::USE_STMT {
            return None;
        }
        let block = node.parent().filter(|p| p.kind() == K::BLOCK)?;
        let arrow = node.first_token_of_kind(K::LEFT_ARROW)?;
        let binders = node
            .children()
            .filter(|child| child.kind() == K::USE_BINDER)
            .map(SyntaxNode::text_range)
            .collect();
        let value = node
            .children()
            .filter(|child| child.text_range().start() >= arrow.text_range().end())
            .last()?;
        let (callee, args) = if value.kind() == K::PATH_EXPR {
            (value.text_range(), Vec::new())
        } else if value.kind() == K::CALL_EXPR {
            let (callee, args) = call_parts(value)?;
            (
                callee.text_range(),
                args.iter().map(|a| a.text_range()).collect(),
            )
        } else {
            return None;
        };
        let stmt = node.text_range();
        let close = block.last_token().filter(|t| t.kind() == K::R_BRACE)?;
        let rest = last_code(node.last_token()?.next_token(), close)
            .map(|last| TextRange::new(stmt.end(), last.text_range().end()));
        Some(Self {
            stmt,
            binders,
            callee,
            args,
            rest,
        })
    }

    /// The range the rewrite replaces.
    fn replaced(&self) -> TextRange {
        self.rest.map_or(self.stmt, |rest| self.stmt.cover(rest))
    }

    /// The kept slices: the callee, the arguments, the binders, the rest.
    fn kept(&self) -> Vec<TextRange> {
        let mut out = vec![self.callee];
        out.extend(&self.args);
        out.extend(&self.binders);
        out.extend(self.rest);
        out
    }

    /// `f(a, fn(p1, p2) {` rest `})`, its `})` on a line of its own at
    /// `indent`, the indentation of the `use`'s line.
    fn write(&self, indent: &str) -> Replacement {
        let mut pieces = vec![Piece::Kept(self.callee), written("(")];
        for &arg in &self.args {
            pieces.push(Piece::Kept(arg));
            pieces.push(written(", "));
        }
        pieces.push(written("fn("));
        push_list(&mut pieces, &self.binders);
        match self.rest {
            Some(rest) => {
                pieces.push(written(") {"));
                pieces.push(Piece::Kept(rest));
                pieces.push(Piece::Written(format!("\n{indent}}})")));
            }
            None => pieces.push(written(") {})")),
        }
        Replacement {
            range: self.replaced(),
            pieces,
        }
    }
}

/// What "Rewrite with `use`" moves: the pieces of a call whose last
/// argument is a closure.
struct CallbackPlan {
    /// The call's range.
    call: TextRange,
    /// Its callee.
    callee: TextRange,
    /// Its arguments before the closure.
    args: Vec<TextRange>,
    /// The closure's parameters, each with its annotation.
    params: Vec<TextRange>,
    /// The closure's body between its braces, to its last token that is
    /// not white space or a line break: from right after the `{` when the
    /// body starts on a later line or with a comment, which then ends the
    /// `use` line, else from its first token. `None` for a body with
    /// nothing but white space.
    body: Option<Body>,
}

/// A closure body to keep, and whether it starts on the `{`'s line with
/// code, so that the `use` line must end before it.
#[derive(Clone, Copy)]
struct Body {
    /// The kept slice.
    range: TextRange,
    /// It starts with code on the `{`'s line.
    needs_break: bool,
}

impl CallbackPlan {
    /// The plan of `node`, a call that is the last statement of a block,
    /// with no `_` among its arguments, whose last argument is a closure
    /// with no return annotation and no parameter that breaks a line
    /// outside its own brackets; a closure that is the only argument needs
    /// a path callee (D-2176).
    fn of(node: SyntaxNode<'_>) -> Option<Self> {
        if node.kind() != K::CALL_EXPR {
            return None;
        }
        last_in_block(node)?;
        let (callee, mut args) = call_parts(node)?;
        let closure = args.pop().filter(|a| a.kind() == K::CLOSURE)?;
        if args.is_empty() && callee.kind() != K::PATH_EXPR {
            return None;
        }
        if closure.first_child_of_kind(K::RET_TYPE).is_some() {
            return None;
        }
        let params: Vec<SyntaxNode<'_>> = closure
            .first_child_of_kind(K::PARAM_LIST)?
            .children()
            .filter(|p| p.kind() == K::PARAM)
            .collect();
        if params.iter().any(|&param| breaks_outside_brackets(param)) {
            return None;
        }
        let params = params.iter().map(|p| p.text_range()).collect();
        let block = closure.first_child_of_kind(K::BLOCK)?;
        let open = block.first_token().filter(|t| t.kind() == K::L_BRACE)?;
        let close = block.last_token().filter(|t| t.kind() == K::R_BRACE)?;
        let body = first_code(open.next_token(), close).and_then(|first| {
            let last = last_code(Some(first), close)?;
            let same_line = !breaks_between(open, first);
            let needs_break = same_line && !is_comment(first.kind());
            let start = if needs_break {
                first.text_range().start()
            } else {
                open.text_range().end()
            };
            Some(Body {
                range: TextRange::new(start, last.text_range().end()),
                needs_break,
            })
        });
        Some(Self {
            call: node.text_range(),
            callee: callee.text_range(),
            args: args.iter().map(|a| a.text_range()).collect(),
            params,
            body,
        })
    }

    /// The range the rewrite replaces: the call.
    const fn replaced(&self) -> TextRange {
        self.call
    }

    /// The kept slices: the callee, the other arguments, the parameters,
    /// the body.
    fn kept(&self) -> Vec<TextRange> {
        let mut out = vec![self.callee];
        out.extend(&self.args);
        out.extend(&self.params);
        out.extend(self.body.map(|body| body.range));
        out
    }

    /// `use p1, p2 <- f(a)`, or `use p <- f` with no other argument, then
    /// the body.
    fn write(&self) -> Replacement {
        let mut pieces = vec![written("use")];
        if !self.params.is_empty() {
            pieces.push(written(" "));
        }
        push_list(&mut pieces, &self.params);
        pieces.push(written(" <- "));
        pieces.push(Piece::Kept(self.callee));
        if !self.args.is_empty() {
            pieces.push(written("("));
            push_list(&mut pieces, &self.args);
            pieces.push(written(")"));
        }
        if let Some(body) = self.body {
            if body.needs_break {
                pieces.push(written("\n"));
            }
            pieces.push(Piece::Kept(body.range));
        }
        Replacement {
            range: self.replaced(),
            pieces,
        }
    }
}

/// The callee and the arguments of `call`, a `CALL_EXPR`, when no
/// argument is a `_`.
fn call_parts(call: SyntaxNode<'_>) -> Option<(SyntaxNode<'_>, Vec<SyntaxNode<'_>>)> {
    let callee = call.first_child().filter(|c| c.kind() != K::ARG_LIST)?;
    let args: Vec<SyntaxNode<'_>> = call.first_child_of_kind(K::ARG_LIST)?.children().collect();
    (!args.iter().any(|a| a.kind() == K::HOLE)).then_some((callee, args))
}

/// The first token from `from` on, before `end`, that is not white space
/// or a line break.
fn first_code<'t>(from: Option<SyntaxToken<'t>>, end: SyntaxToken<'t>) -> Option<SyntaxToken<'t>> {
    let mut at = from;
    while let Some(token) = at {
        if token == end {
            return None;
        }
        if !is_space(token.kind()) {
            return Some(token);
        }
        at = token.next_token();
    }
    None
}

/// The last token from `from` on, before `end`, that is not white space
/// or a line break.
fn last_code<'t>(from: Option<SyntaxToken<'t>>, end: SyntaxToken<'t>) -> Option<SyntaxToken<'t>> {
    let mut last = None;
    let mut at = from;
    while let Some(token) = at {
        if token == end {
            break;
        }
        if !is_space(token.kind()) {
            last = Some(token);
        }
        at = token.next_token();
    }
    last
}

/// Whether a line break stands between `a` and `b`, a later token.
fn breaks_between(a: SyntaxToken<'_>, b: SyntaxToken<'_>) -> bool {
    let mut at = a.next_token();
    while let Some(token) = at {
        if token == b {
            return false;
        }
        if token.kind() == K::NEWLINE {
            return true;
        }
        at = token.next_token();
    }
    false
}

/// Whether `param` holds a line break outside every bracket pair of its
/// own: `(`, `[`, `{` or a type's `<`. Inside the closure's parentheses
/// such a break is ignored (spec §2.8), but a `use` binder stands outside
/// them, where it would end the statement, so "Rewrite with `use`" is not
/// offered. A node starts and ends at a significant token, so a break at
/// depth 0 always has code of the parameter on both sides.
fn breaks_outside_brackets(param: SyntaxNode<'_>) -> bool {
    let mut depth = 0_u32;
    for token in param.tokens() {
        let kind = token.kind();
        if matches!(kind, K::L_PAREN | K::L_BRACK | K::L_BRACE | K::LT) {
            depth = depth.saturating_add(1);
        } else if matches!(kind, K::R_PAREN | K::R_BRACK | K::R_BRACE | K::GT) {
            depth = depth.saturating_sub(1);
        } else if kind == K::NEWLINE && depth == 0 {
            return true;
        }
    }
    false
}

/// White space or a line break.
fn is_space(kind: K) -> bool {
    matches!(kind, K::WHITESPACE | K::NEWLINE)
}

/// A comment of any kind.
fn is_comment(kind: K) -> bool {
    matches!(kind, K::COMMENT | K::DOC_COMMENT | K::MODULE_DOC)
}

/// `items` as kept slices, separated by `, `.
fn push_list(pieces: &mut Vec<Piece>, items: &[TextRange]) {
    for (n, &item) in items.iter().enumerate() {
        if n > 0 {
            pieces.push(written(", "));
        }
        pieces.push(Piece::Kept(item));
    }
}

/// New text.
fn written(text: &str) -> Piece {
    Piece::Written(text.to_owned())
}

#[cfg(test)]
#[path = "use_tests.rs"]
mod tests;
