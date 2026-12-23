//! The faults that `cheby verify --mutate` plants in a body (D-3065): each one
//! expression that another of the same type takes the place of, so that every
//! changed body type-checks, with the text that shows the change.

use std::fmt::Write as _;
use std::ops::Range;

use cheby_diag::{FileId, Span, TextRange, TextSize};
use cheby_iface::{CtorFields, DefId, Idx as _, ItemSig, Ty, TyKind, builtin};
use cheby_types::thir::{
    Arm, BinOpKind, Body, Callee, Expr, ExprId, ExprKind, FloatLit, FnDef, Lit, OpImpl, PatKind,
    Stmt,
};

use crate::verify::program::Program;
use crate::verify::prove::int_literal;

/// One change of a body.
#[derive(Clone, Debug)]
pub(crate) struct Fault {
    /// The expression that is replaced.
    pub(super) target: ExprId,
    /// What takes its place: the last one, which may hold those before it. They
    /// have the ids after the body's own.
    new: Vec<Expr>,
    /// Where the change is reported.
    pub(super) at: Span,
    pub(super) label: String,
    /// The changes of the text, in its order.
    edits: Vec<(Range<usize>, String)>,
    /// Whether it may make other calls than the original, which equal values
    /// at its place do not rule out.
    pub(super) calls: bool,
}

impl Fault {
    /// `f` with the change made, or with `beside` with the new expressions
    /// after those of the body and in no use, and the id of the one that would
    /// take the target's place.
    pub(super) fn plant(&self, f: &FnDef, beside: bool) -> Option<(FnDef, ExprId)> {
        let mut f = f.clone();
        let body = f.body.as_mut()?;
        let mut last = self.target;
        for expr in &self.new {
            last = body.exprs.push(expr.clone()).ok()?;
        }
        if !beside {
            let expr = body.exprs.get(last)?.clone();
            *body.exprs.get_mut(self.target)? = expr;
        }
        Some((f, last))
    }

    /// The lines that change, as they are and as they would be.
    pub(super) fn diff(&self, program: &Program<'_>) -> String {
        let text = program.file_text(self.at.file).unwrap_or_default();
        let start = self.edits.first().map_or(0, |(range, _)| range.start);
        let end = self.edits.last().map_or(0, |(range, _)| range.end);
        let from = text
            .get(..start)
            .and_then(|before| before.rfind('\n'))
            .map_or(0, |at| at.saturating_add(1));
        let to = text
            .get(end..)
            .and_then(|after| after.find('\n'))
            .map_or(text.len(), |at| end.saturating_add(at));
        let old = text.get(from..to).unwrap_or_default();
        let mut new = String::new();
        let mut at = from;
        for (range, by) in &self.edits {
            new.push_str(text.get(at..range.start).unwrap_or_default());
            new.push_str(by);
            at = range.end;
        }
        new.push_str(text.get(at..to).unwrap_or_default());
        lines(old, &new)
    }
}

/// The lines of `old` and `new` that differ, without their common indentation.
fn lines(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let same = |at: usize| old.len() == new.len() && old.get(at) == new.get(at);
    let mut shown = Vec::new();
    for (sign, side) in [("-", &old), ("+", &new)] {
        for (at, line) in side.iter().enumerate() {
            if !same(at) {
                shown.push((sign, *line));
            }
        }
    }
    let indent = |line: &str| line.len().saturating_sub(line.trim_start().len());
    let common = shown.iter().map(|(_, line)| indent(line)).min();
    let mut out = String::new();
    for (sign, line) in shown {
        let line = line.get(common.unwrap_or_default()..).unwrap_or(line);
        let _ = writeln!(out, "{sign} {line}");
    }
    out.truncate(out.trim_end().len());
    out
}

/// Every fault of the body of `f`, by place.
pub(super) fn of(program: &Program<'_>, f: &FnDef) -> Vec<Fault> {
    let Some(body) = f.body.as_ref() else {
        return Vec::new();
    };
    let mut finder = Finder {
        program,
        body,
        out: Vec::new(),
    };
    finder.visit(body.value, true);
    let mut out = finder.out;
    // What has no text of its own cannot be shown, nor told from what the
    // compiler wrote. The sort keeps the order of those at one place.
    out.retain(|fault| !fault.edits.is_empty());
    out.sort_by_key(|fault| (fault.at.range.start(), fault.at.range.end()));
    out
}

struct Finder<'a, 'p> {
    program: &'a Program<'p>,
    body: &'a Body,
    out: Vec<Fault>,
}

impl Finder<'_, '_> {
    fn text(&self, span: Span) -> &str {
        self.program
            .file_text(span.file)
            .and_then(|text| text.get(bytes(span)))
            .unwrap_or_default()
    }

    /// Adds the fault that puts `by` in the place of `target`, and `text` in
    /// that of the text at `at`.
    fn replace(&mut self, target: ExprId, by: ExprKind, at: Span, text: String) {
        let Some(expr) = self.body.expr(target) else {
            return;
        };
        let label = format!("`{}` becomes `{text}`", short(self.text(at)));
        let new = Expr {
            kind: by,
            ty: expr.ty,
            span: expr.span,
        };
        self.out.push(Fault {
            target,
            new: vec![new],
            at,
            label,
            edits: vec![(bytes(at), text)],
            calls: false,
        });
    }

    /// Visits `id`, and what it holds but the contracts and the messages.
    /// `result` says that its value is one that the function gives.
    fn visit(&mut self, id: ExprId, result: bool) {
        let body = self.body;
        let Some(expr) = body.expr(id) else {
            return;
        };
        self.of_kind(id, expr);
        if result {
            self.of_result(id, expr);
        }
        match &expr.kind {
            ExprKind::Contracted { body, .. } => self.visit(*body, result),
            ExprKind::LocalFn { body, .. } => self.visit(*body, true),
            ExprKind::Block { stmts, tail } => {
                for stmt in stmts {
                    match stmt {
                        Stmt::Let { init, .. }
                        | Stmt::Expr(init)
                        | Stmt::LetAssert { init, .. } => self.visit(*init, false),
                        // An `assert` states what holds, as a clause does.
                        Stmt::Assert { .. } | _ => {}
                    }
                }
                if let Some(tail) = tail {
                    self.visit(*tail, result);
                }
            }
            ExprKind::Case { subjects, arms, .. } => {
                for &subject in subjects {
                    self.visit(subject, false);
                }
                for arm in arms {
                    if let Some(guard) = arm.guard {
                        self.visit(guard, false);
                    }
                    self.visit(arm.body, result);
                }
            }
            ExprKind::Refined { value, .. } => self.visit(*value, result),
            ExprKind::Panic { .. } => {}
            kind @ (ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Call { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _) => {
                for child in kind.children() {
                    self.visit(child, false);
                }
            }
        }
    }

    /// The faults of `expr` itself.
    fn of_kind(&mut self, id: ExprId, expr: &Expr) {
        match &expr.kind {
            ExprKind::Lit(lit) => self.literal(id, lit, expr.span),
            ExprKind::Ctor { ctor, ty_args } => {
                let other = self.other_unit(expr.ty, Some(*ctor));
                if let Some(other) = other
                    && self
                        .text(expr.span)
                        .ends_with(self.program.short_name(*ctor))
                {
                    let by = ExprKind::Ctor {
                        ctor: other,
                        ty_args: ty_args.clone(),
                    };
                    let name = self.program.short_name(other).to_owned();
                    self.replace(id, by, expr.span, name);
                }
            }
            ExprKind::Not(inner) => {
                let sign = first(expr.span, 1);
                if let Some(value) = self.body.expr(*inner)
                    && self.text(sign) == "!"
                {
                    let kind = value.kind.clone();
                    let label = "the `!` goes".to_owned();
                    self.replace(id, kind, sign, String::new());
                    if let Some(fault) = self.out.last_mut() {
                        fault.label = label;
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs, imp } => self.operator(id, *op, (*lhs, *rhs), imp),
            ExprKind::Case { arms, .. } => self.arms(id, expr, arms),
            ExprKind::Call { callee, args } => self.arguments(id, expr, callee, args),
            ExprKind::Local(_)
            | ExprKind::Block { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::Contracted { .. }
            | ExprKind::Refined { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _ => {}
        }
    }

    fn literal(&mut self, id: ExprId, lit: &Lit, span: Span) {
        let written = self.text(span);
        if !written.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            return;
        }
        match lit {
            Lit::Int(n) => {
                let Some(next) = next_number(*n) else {
                    return;
                };
                self.replace(id, ExprKind::Lit(Lit::Int(next)), span, int_literal(next));
            }
            Lit::Float(FloatLit { wide, narrow }) => {
                let next = FloatLit {
                    wide: wide + 1.0,
                    narrow: narrow + 1.0,
                };
                let text = format!("{:?}", next.wide);
                self.replace(id, ExprKind::Lit(Lit::Float(next)), span, text);
            }
            Lit::Str(_) | _ => {}
        }
    }

    fn operator(&mut self, id: ExprId, op: BinOpKind, (lhs, rhs): (ExprId, ExprId), imp: &OpImpl) {
        let (Some(left), Some(right)) = (self.body.expr(lhs), self.body.expr(rhs)) else {
            return;
        };
        if left.span.file != right.span.file || left.span.range.end() > right.span.range.start() {
            return;
        }
        let between = Span::new(
            left.span.file,
            TextRange::new(left.span.range.end(), right.span.range.start()),
        );
        let (old, others) = others(op, matches!(imp, OpImpl::Builtin));
        let Some(at) = code_find(self.text(between), old) else {
            return;
        };
        let at = part(between, at, old.len());
        for &(op, text) in others {
            let by = ExprKind::Binary {
                op,
                lhs,
                rhs,
                imp: imp.clone(),
            };
            self.replace(id, by, at, text.to_owned());
            if matches!(op, BinOpKind::And | BinOpKind::Or) {
                self.calls_differ();
            }
        }
    }

    /// Says of the last fault that it may make other calls.
    fn calls_differ(&mut self) {
        if let Some(fault) = self.out.last_mut() {
            fault.calls = true;
        }
    }

    /// Neighbours among the arms of a `case` that bind nothing, with their
    /// bodies swapped.
    fn arms(&mut self, id: ExprId, expr: &Expr, arms: &[Arm]) {
        let ExprKind::Case {
            subjects, origin, ..
        } = &expr.kind
        else {
            return;
        };
        let binds = |arm: &Arm| {
            let mut binds = false;
            for pat in &arm.pats {
                pat.walk(&mut |p| {
                    binds |= matches!(p.kind, PatKind::Bind(_) | PatKind::As { .. });
                });
            }
            binds
        };
        let with = |arms: Box<[Arm]>| Expr {
            kind: ExprKind::Case {
                subjects: subjects.clone(),
                arms,
                origin: *origin,
            },
            ty: expr.ty,
            span: expr.span,
        };
        // A number that a pattern asks for, moved by one.
        let numbers = |arms: &mut [Arm], f: &mut dyn FnMut(&mut i128, Span)| {
            for pat in arms.iter_mut().flat_map(|arm| arm.pats.iter_mut()) {
                pat.walk_mut(&mut |pat| {
                    if let PatKind::Lit(Lit::Int(n)) = &mut pat.kind {
                        f(n, pat.span);
                    }
                });
            }
        };
        let mut found = Vec::new();
        let mut arms_of: Box<[Arm]> = arms.into();
        numbers(&mut arms_of, &mut |n, span| found.push((*n, span)));
        for (n, span) in found {
            let digits = self.text(span).starts_with(|c: char| c.is_ascii_digit());
            let Some(next) = next_number(n).filter(|_| digits) else {
                continue;
            };
            let mut arms: Box<[Arm]> = arms.into();
            numbers(&mut arms, &mut |n, at| {
                if at == span {
                    *n = next;
                }
            });
            let text = int_literal(next);
            self.out.push(Fault {
                target: id,
                new: vec![with(arms)],
                at: span,
                label: format!("`{}` becomes `{text}`", self.text(span)),
                edits: vec![(bytes(span), text)],
                calls: true,
            });
        }
        for (at, pair) in arms.windows(2).enumerate() {
            let [one, two] = pair else { continue };
            let (Some(a), Some(b)) = (self.body.expr(one.body), self.body.expr(two.body)) else {
                continue;
            };
            let (first, second) = (self.text(a.span).to_owned(), self.text(b.span).to_owned());
            if binds(one)
                || binds(two)
                || a.ty != b.ty
                || first == second
                || first.is_empty()
                || second.is_empty()
                || a.span.file != b.span.file
                || a.span.range.end() > b.span.range.start()
            {
                continue;
            }
            let mut arms: Box<[Arm]> = arms.into();
            if let Some([one, two]) = arms.get_mut(at..at.saturating_add(2)) {
                std::mem::swap(&mut one.body, &mut two.body);
            }
            let edits = vec![(bytes(a.span), second), (bytes(b.span), first)];
            self.out.push(Fault {
                target: id,
                new: vec![with(arms)],
                at: a.span,
                label: "this and the next arm swap their values".to_owned(),
                edits,
                calls: true,
            });
        }
    }

    /// Neighbours among the arguments of a call that have the same type,
    /// swapped.
    fn arguments(&mut self, id: ExprId, expr: &Expr, callee: &Callee, args: &[ExprId]) {
        for at in 0..args.len().saturating_sub(1) {
            let next = at.saturating_add(1);
            let (Some(&x), Some(&y)) = (args.get(at), args.get(next)) else {
                continue;
            };
            let (Some(a), Some(b)) = (self.body.expr(x), self.body.expr(y)) else {
                continue;
            };
            let (first, second) = (self.text(a.span).to_owned(), self.text(b.span).to_owned());
            if a.ty != b.ty
                || first == second
                || first.is_empty()
                || second.is_empty()
                || a.span.file != b.span.file
                || a.span.range.end() > b.span.range.start()
            {
                continue;
            }
            let mut swapped: Box<[ExprId]> = args.into();
            swapped.swap(at, next);
            let label = format!("`{}` and `{}` swap", short(&first), short(&second));
            let edits = vec![(bytes(a.span), second), (bytes(b.span), first)];
            self.out.push(Fault {
                target: id,
                new: vec![Expr {
                    kind: ExprKind::Call {
                        callee: callee.clone(),
                        args: swapped,
                    },
                    ty: expr.ty,
                    span: expr.span,
                }],
                at: a.span,
                label,
                edits,
                calls: true,
            });
        }
    }

    /// The fault of `expr`, whose value the function gives: another value.
    fn of_result(&mut self, id: ExprId, expr: &Expr) {
        let written = self.text(expr.span);
        if written.is_empty() {
            return;
        }
        match &expr.kind {
            // Their parts are results, or have a fault of their own.
            ExprKind::Block { .. }
            | ExprKind::Case { .. }
            | ExprKind::Contracted { .. }
            | ExprKind::Refined { .. }
            | ExprKind::Lit(Lit::Int(_) | Lit::Float(_))
            | ExprKind::Ctor { .. }
            | ExprKind::Not(_)
            | ExprKind::Panic { .. } => {}
            ExprKind::Lit(Lit::Str(text)) if text.is_empty() => {}
            ExprKind::List { items } if items.is_empty() => {}
            ExprKind::Binary { .. } if expr.ty == Ty::BOOL => {}
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Call { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _ => self.other_value(id, expr),
        }
    }

    /// Adds the fault that puts another value of its type in the place of
    /// `expr`, where one is known.
    fn other_value(&mut self, id: ExprId, expr: &Expr) {
        if expr.ty == Ty::INT {
            return self.one_more(id, expr);
        }
        if expr.ty == Ty::BOOL {
            return self.negated(id, expr);
        }
        let (by, text) = if expr.ty == Ty::STRING {
            (ExprKind::Lit(Lit::Str("".into())), "\"\"".to_owned())
        } else {
            let TyKind::Named { def, args } = self.program.kind(expr.ty) else {
                return;
            };
            if *def == builtin::LIST {
                (ExprKind::List { items: [].into() }, "[]".to_owned())
            } else if let Some(ctor) = self.other_unit(expr.ty, None) {
                let ty_args = args.clone();
                let name = self.program.short_name(ctor).to_owned();
                (ExprKind::Ctor { ctor, ty_args }, name)
            } else {
                return;
            }
        };
        self.replace(id, by, expr.span, text);
        self.calls_differ();
    }

    /// The `Int` after the value of `expr`.
    fn one_more(&mut self, id: ExprId, expr: &Expr) {
        let part = |kind| Expr {
            kind,
            ty: expr.ty,
            span: expr.span,
        };
        let len = self.body.exprs.len();
        let (Some(value), Some(one)) = (
            ExprId::from_usize(len),
            ExprId::from_usize(len.saturating_add(1)),
        ) else {
            return;
        };
        let sum = ExprKind::Binary {
            op: BinOpKind::Add,
            lhs: value,
            rhs: one,
            imp: OpImpl::Builtin,
        };
        self.wrapped(
            id,
            expr,
            vec![
                part(expr.kind.clone()),
                part(ExprKind::Lit(Lit::Int(1))),
                part(sum),
            ],
            "",
            " + 1",
        );
    }

    /// The other `Bool` than the value of `expr`.
    fn negated(&mut self, id: ExprId, expr: &Expr) {
        let Some(value) = ExprId::from_usize(self.body.exprs.len()) else {
            return;
        };
        let part = |kind| Expr {
            kind,
            ty: expr.ty,
            span: expr.span,
        };
        let new = vec![part(expr.kind.clone()), part(ExprKind::Not(value))];
        self.wrapped(id, expr, new, "!", "");
    }

    /// Adds the fault that writes `before` and `after` around `expr`.
    fn wrapped(&mut self, id: ExprId, expr: &Expr, new: Vec<Expr>, before: &str, after: &str) {
        let range = bytes(expr.span);
        let written = self.text(expr.span);
        // A name and a call need no parentheses.
        let plain = matches!(
            expr.kind,
            ExprKind::Local(_)
                | ExprKind::Call { .. }
                | ExprKind::Field { .. }
                | ExprKind::ConstRef { .. }
        ) && !written.contains("|>");
        let sum = matches!(
            expr.kind,
            ExprKind::Binary {
                op: BinOpKind::Add | BinOpKind::Sub | BinOpKind::Mul | BinOpKind::Div,
                ..
            }
        ) && before.is_empty();
        let (open, close) = if plain || sum { ("", "") } else { ("(", ")") };
        let label = format!(
            "the result is `{before}{open}{}{close}{after}`",
            short(written)
        );
        self.out.push(Fault {
            target: id,
            new,
            at: expr.span,
            label,
            edits: vec![
                (range.start..range.start, format!("{before}{open}")),
                (range.end..range.end, format!("{close}{after}")),
            ],
            calls: false,
        });
    }

    /// A constructor without fields of the type `ty`, the one after `than`
    /// when it is one of them.
    fn other_unit(&self, ty: Ty, than: Option<DefId>) -> Option<DefId> {
        let TyKind::Named { def, .. } = self.program.kind(ty) else {
            return None;
        };
        let units: Vec<DefId> = self
            .program
            .ctors(*def)
            .into_iter()
            .filter(|&ctor| {
                matches!(
                    self.program.item(ctor).map(|item| &item.sig),
                    Some(ItemSig::Ctor(sig)) if matches!(sig.fields, CtorFields::Unit)
                )
            })
            .collect();
        let at = than.and_then(|than| units.iter().position(|&ctor| ctor == than));
        let next = at.map_or(0, |at| at.saturating_add(1));
        let found = units.get(next).or_else(|| units.first()).copied();
        // `Nil` is alone in its type, and says nothing.
        found.filter(|&ctor| Some(ctor) != than && self.program.ctors(*def).len() > 1)
    }
}

/// How `op` is written, and the operators that take its place: the neighbour
/// at the boundary and the opposite of a comparison, and another operation
/// where both are `builtin`.
fn others(op: BinOpKind, builtin: bool) -> (&'static str, &'static [(BinOpKind, &'static str)]) {
    use BinOpKind as B;
    let (text, others): (_, &[_]) = match op {
        B::Lt => return ("<", &[(B::Le, "<="), (B::Ge, ">=")]),
        B::Le => return ("<=", &[(B::Lt, "<"), (B::Gt, ">")]),
        B::Gt => return (">", &[(B::Ge, ">="), (B::Le, "<=")]),
        B::Ge => return (">=", &[(B::Gt, ">"), (B::Lt, "<")]),
        B::Eq => return ("==", &[(B::Ne, "!=")]),
        B::Ne => return ("!=", &[(B::Eq, "==")]),
        B::And => ("&&", &[(B::Or, "||")]),
        B::Or => ("||", &[(B::And, "&&")]),
        B::Add => ("+", &[(B::Sub, "-")]),
        B::Sub => ("-", &[(B::Add, "+")]),
        B::Mul => ("*", &[(B::Add, "+")]),
        B::Div => ("/", &[(B::Mul, "*")]),
        B::Rem => ("%", &[(B::Div, "/")]),
        B::BitAnd => ("&", &[(B::BitOr, "|")]),
        B::BitOr => ("|", &[(B::BitAnd, "&")]),
        B::BitXor => ("^", &[(B::BitOr, "|")]),
        B::Shl => ("<<", &[(B::Shr, ">>")]),
        B::Shr => (">>", &[(B::Shl, "<<")]),
    };
    (text, if builtin { others } else { &[] })
}

/// The number after `n`, or the one before it where `n` may be the last of a
/// sized type.
fn next_number(n: i128) -> Option<i128> {
    let next = n.checked_add(1)?;
    let last = n >= 127 && next.count_ones() == 1;
    if last { n.checked_sub(1) } else { Some(next) }
}

/// The first place of `what` in `text` outside its comments.
fn code_find(text: &str, what: &str) -> Option<usize> {
    let mut at = 0_usize;
    for line in text.split_inclusive('\n') {
        let code = line.split("//").next().unwrap_or_default();
        if let Some(found) = code.find(what) {
            return at.checked_add(found);
        }
        at = at.checked_add(line.len())?;
    }
    None
}

/// The first line of `text`, with `…` for the others.
fn short(text: &str) -> String {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default().to_owned();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

/// The bytes of `span` in its file.
fn bytes(span: Span) -> Range<usize> {
    let at = |size: TextSize| usize::try_from(size).unwrap_or(usize::MAX);
    at(span.range.start())..at(span.range.end())
}

/// The `len` bytes at `at` of `span`.
fn part(span: Span, at: usize, len: usize) -> Span {
    let size = |n: usize| TextSize::from(u32::try_from(n).unwrap_or(u32::MAX));
    let start = bytes(span).start.saturating_add(at);
    in_file(span.file, size(start), size(start.saturating_add(len)))
}

/// The first `len` bytes of `span`.
fn first(span: Span, len: usize) -> Span {
    part(span, 0, len)
}

const fn in_file(file: FileId, start: TextSize, end: TextSize) -> Span {
    Span::new(file, TextRange::new(start, end))
}
