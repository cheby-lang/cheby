//! Makes the statements of the structured code read as if written by hand:
//! jumps that go where control goes anyway, labels that nothing uses and
//! `else` after a jump go away.

use crate::ast::{Expr, Label, Stmt, StmtKind, breaks, ends};
use crate::emit::Block;

/// A jump that has no effect at the end of a list of statements.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Idle {
    Break(Label),
    Continue(Label),
    /// `return;`
    Return,
}

impl Idle {
    fn is(self, s: &StmtKind) -> bool {
        match s {
            StmtKind::Break(l) => self == Self::Break(*l),
            StmtKind::Continue(l) => self == Self::Continue(*l),
            StmtKind::Return(Expr::Undefined) => self == Self::Return,
            StmtKind::Return(_)
            | StmtKind::Let(..)
            | StmtKind::Assign(..)
            | StmtKind::Store(..)
            | StmtKind::Expr(_)
            | StmtKind::Panic(_)
            | StmtKind::If(..)
            | StmtKind::Switch(..)
            | StmtKind::Block(..)
            | StmtKind::Loop(..)
            | StmtKind::Throw(_)
            | StmtKind::Try(..) => false,
        }
    }
}

/// Removes `idle` where it ends `body`.
pub(super) fn strip(body: &mut Block, idle: Idle) {
    if body.last().is_some_and(|s| idle.is(&s.kind)) {
        body.pop();
        return;
    }
    let Some(last) = body.last_mut() else {
        return;
    };
    match &mut last.kind {
        StmtKind::If(_, a, b) => {
            strip(a, idle);
            strip(b, idle);
        }
        StmtKind::Switch(_, cases) => {
            for (_, b) in cases {
                strip(b, idle);
            }
        }
        StmtKind::Block(_, b) => strip(b, idle),
        StmtKind::Try(a, b) => {
            strip(a, idle);
            strip(b, idle);
        }
        // The end of a loop's body is not the end of the loop.
        StmtKind::Loop(..)
        | StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_) => {}
    }
}

/// The body of a function in its final form.
pub(super) fn function(mut body: Block) -> Block {
    strip(&mut body, Idle::Return);
    list(body)
}

/// `body` in its final form.
fn list(body: Block) -> Block {
    let mut out: Block = Vec::with_capacity(body.len());
    for s in body {
        // Nothing runs after a jump.
        if ends(&out) {
            break;
        }
        stmt(s, &mut out);
    }
    out
}

fn stmt(s: Stmt, out: &mut Block) {
    let at = s.at;
    match s.kind {
        StmtKind::Block(label, mut body) => {
            strip(&mut body, Idle::Break(label));
            if breaks(&body, label) {
                // A loop at the end of the block has the block's end.
                let in_loop = match body.split_last_mut() {
                    Some((last, before)) if !breaks(before, label) => match &mut last.kind {
                        StmtKind::Loop(l, inner) => {
                            retarget(inner, label, *l);
                            true
                        }
                        StmtKind::Let(..)
                        | StmtKind::Assign(..)
                        | StmtKind::Store(..)
                        | StmtKind::Expr(_)
                        | StmtKind::Panic(_)
                        | StmtKind::If(..)
                        | StmtKind::Switch(..)
                        | StmtKind::Block(..)
                        | StmtKind::Break(_)
                        | StmtKind::Continue(_)
                        | StmtKind::Return(_)
                        | StmtKind::Try(..)
                        | StmtKind::Throw(_) => false,
                    },
                    _ => false,
                };
                if !in_loop {
                    out.push(StmtKind::Block(label, list(body)).at(at));
                    return;
                }
            }
            out.extend(list(body));
        }
        StmtKind::Loop(label, mut body) => {
            strip(&mut body, Idle::Continue(label));
            out.push(StmtKind::Loop(label, list(body)).at(at));
        }
        StmtKind::If(c, a, b) => {
            let (a, b) = (list(a), list(b));
            branch(c, a, b, at, out);
        }
        StmtKind::Switch(on, cases) => {
            let cases = cases.into_iter().map(|(v, b)| (v, list(b))).collect();
            out.push(StmtKind::Switch(on, cases).at(at));
        }
        StmtKind::Try(a, b) => out.push(StmtKind::Try(list(a), list(b)).at(at)),
        kind @ (StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_)) => out.push(kind.at(at)),
    }
}

/// An `if`. What follows an arm that jumps away needs no `else`.
fn branch(c: Expr, a: Block, b: Block, at: crate::ast::At, out: &mut Block) {
    if a.is_empty() && b.is_empty() {
        if c.has_effect() {
            out.push(StmtKind::Expr(c).at(at));
        }
    } else if a.is_empty() {
        out.push(StmtKind::If(c.negated(), b, Vec::new()).at(at));
    } else if b.is_empty() {
        out.push(StmtKind::If(c, a, Vec::new()).at(at));
    } else if ends(&b) && (!ends(&a) || weight(&b) < weight(&a)) {
        out.push(StmtKind::If(c.negated(), b, Vec::new()).at(at));
        out.extend(a);
    } else if ends(&a) {
        out.push(StmtKind::If(c, a, Vec::new()).at(at));
        out.extend(b);
    } else {
        out.push(StmtKind::If(c, a, b).at(at));
    }
}

/// The number of statements in `body`.
fn weight(body: &Block) -> usize {
    body.iter()
        .map(|s| match &s.kind {
            StmtKind::If(_, a, b) | StmtKind::Try(a, b) => {
                weight(a).saturating_add(weight(b)).saturating_add(1)
            }
            StmtKind::Switch(_, cases) => cases
                .iter()
                .map(|(_, b)| weight(b))
                .fold(1, usize::saturating_add),
            StmtKind::Block(_, b) | StmtKind::Loop(_, b) => weight(b).saturating_add(1),
            StmtKind::Let(..)
            | StmtKind::Assign(..)
            | StmtKind::Store(..)
            | StmtKind::Expr(_)
            | StmtKind::Panic(_)
            | StmtKind::Break(_)
            | StmtKind::Continue(_)
            | StmtKind::Return(_)
            | StmtKind::Throw(_) => 1,
        })
        .fold(0, usize::saturating_add)
}

/// Makes every `break from` in `body` a `break to`.
fn retarget(body: &mut Block, from: Label, to: Label) {
    for s in body {
        match &mut s.kind {
            StmtKind::Break(l) if *l == from => *l = to,
            StmtKind::If(_, a, b) | StmtKind::Try(a, b) => {
                retarget(a, from, to);
                retarget(b, from, to);
            }
            StmtKind::Switch(_, cases) => {
                for (_, b) in cases {
                    retarget(b, from, to);
                }
            }
            StmtKind::Block(_, b) | StmtKind::Loop(_, b) => retarget(b, from, to),
            StmtKind::Let(..)
            | StmtKind::Assign(..)
            | StmtKind::Store(..)
            | StmtKind::Expr(_)
            | StmtKind::Panic(_)
            | StmtKind::Break(_)
            | StmtKind::Continue(_)
            | StmtKind::Return(_)
            | StmtKind::Throw(_) => {}
        }
    }
}
