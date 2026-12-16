//! Prints a syntax tree as the text and the open places of a
//! [`Body`](crate::record::Body). Here variables get their names: their own
//! when it is free where they are visible, with a number otherwise.

use cheby_iface::Ice;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::ast::{self, At, Expr, Label, Stmt, StmtKind, UnOp, Var, prec};
use crate::emit::ItemCx;
use crate::names;
use crate::record::{Arg, Body, Callee, Func, Op, Site, Span, SymbolId};

/// The body of an item that is the function `func`.
pub(crate) fn function(func: &ast::Func, item: ItemCx) -> Result<Body, Ice> {
    let mut p = Printer::new(item);
    p.note_assigned(&func.body);
    p.scope(|p| {
        let params = p.params(&func.params)?;
        let body = p.block_span(&func.body)?;
        p.set_func(0, |f| {
            f.arity = length(func.params.len());
            f.params = params;
            f.body = body;
            f.end = body.end;
        })
    })?;
    Ok(p.finish())
}

/// The body of an item that is the value `value`.
pub(crate) fn value(value: &Expr, item: ItemCx) -> Result<Body, Ice> {
    let mut p = Printer::new(item);
    p.expr(value, prec::ANY)?;
    Ok(p.finish())
}

/// `text` as a JS string.
pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') => {
                let code = format!("\\u{{{:x}}}", u32::from(c));
                out.push_str(&code);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A length as the record holds it. A text is far below 4 GiB.
fn length(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Text with names in it, for an item that is no tree.
#[derive(Debug, Default)]
pub(crate) struct Text {
    out: String,
    ops: Vec<Op>,
    /// Where the text that is in no op yet starts.
    open: u32,
}

impl Text {
    pub(crate) fn push(&mut self, text: &str) {
        self.out.push_str(text);
    }

    pub(crate) fn sym(&mut self, id: SymbolId) {
        self.op(Op::Sym(id));
    }

    pub(crate) fn fn_value(&mut self, id: SymbolId) {
        self.op(Op::FnValue(id));
    }

    fn op(&mut self, op: Op) {
        self.close();
        self.ops.push(op);
    }

    /// Puts the open text into an op.
    fn close(&mut self) {
        let end = length(self.out.len());
        if end > self.open {
            self.ops.push(Op::Text {
                start: self.open,
                end,
            });
            self.open = end;
        }
    }

    /// The number of the next op.
    fn at(&mut self) -> u32 {
        self.close();
        length(self.ops.len())
    }

    pub(crate) fn finish(mut self) -> Body {
        self.close();
        Body {
            text: self.out.into(),
            ops: self.ops,
            funcs: vec![Func::default()],
            ..Body::default()
        }
    }
}

/// What an unlabelled `break` or `continue` can mean.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Loop(Label),
    Switch,
}

#[derive(Debug)]
struct Printer {
    out: Text,
    item: ItemCx,
    funcs: Vec<Func>,
    sites: Vec<Site>,
    /// The chosen name of each variable.
    names: Vec<Option<Box<str>>>,
    /// The names that are visible.
    visible: FxHashSet<Box<str>>,
    /// The visible names in the order of their declarations.
    declared: Vec<Box<str>>,
    /// The variables that are assigned after their declaration.
    assigned: FxHashSet<Var>,
    labels: FxHashMap<Label, String>,
    targets: Vec<Target>,
    indent: u32,
    /// The function that is printed.
    func: u32,
    /// The temporaries in use ([`Site::depth`]).
    depth: u32,
    at: At,
}

impl Printer {
    fn new(item: ItemCx) -> Self {
        let funcs = usize::try_from(item.funcs).unwrap_or(1);
        Self {
            out: Text::default(),
            funcs: vec![Func::default(); funcs],
            sites: Vec::new(),
            names: vec![None; item.vars.len()],
            visible: FxHashSet::default(),
            declared: Vec::new(),
            assigned: FxHashSet::default(),
            labels: FxHashMap::default(),
            targets: Vec::new(),
            indent: 0,
            func: 0,
            depth: 0,
            at: None,
            item,
        }
    }

    fn finish(self) -> Body {
        let mut body = self.out.finish();
        body.funcs = self.funcs;
        body.sites = self.sites;
        body.escapes = self.item.escapes.into_iter().collect();
        body
    }

    fn set_func(&mut self, id: u32, f: impl FnOnce(&mut Func)) -> Result<(), Ice> {
        let func = usize::try_from(id)
            .ok()
            .and_then(|n| self.funcs.get_mut(n))
            .ok_or_else(|| Ice::new("a JS function without a number"))?;
        f(func);
        Ok(())
    }

    // Names

    /// Runs `f` in a scope of its own.
    fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, Ice>) -> Result<T, Ice> {
        let outer = self.declared.len();
        let result = f(self);
        for name in self.declared.split_off(outer) {
            self.visible.remove(&name);
        }
        result
    }

    /// Declares `var` and writes its name.
    fn declare(&mut self, var: Var) -> Result<(), Ice> {
        let index = usize::try_from(var.0).unwrap_or(usize::MAX);
        let own = self
            .item
            .vars
            .get(index)
            .ok_or_else(|| Ice::new("a JS variable without a name"))?
            .clone();
        let mut n: u32 = 0;
        let name: Box<str> = loop {
            let name = match &own {
                Some(own) if n == 0 && !names::is_reserved(own) => own.clone(),
                Some(own) => format!("{own}${}", n.max(1)).into(),
                None => format!("${}", n.saturating_add(1)).into(),
            };
            if !self.visible.contains(&name) {
                break name;
            }
            n = n.saturating_add(1);
        };
        self.visible.insert(name.clone());
        self.declared.push(name.clone());
        self.out.push(&name);
        if let Some(slot) = self.names.get_mut(index) {
            *slot = Some(name);
        }
        Ok(())
    }

    fn var(&mut self, var: Var) -> Result<(), Ice> {
        let name = usize::try_from(var.0)
            .ok()
            .and_then(|n| self.names.get(n))
            .and_then(Option::as_deref)
            .ok_or_else(|| {
                Ice::new(format!(
                    "the JS variable {var:?} is used before it is declared"
                ))
            })?;
        self.out.push(name);
        Ok(())
    }

    /// Notes the variables that `body` assigns, for `let` and `const`.
    fn note_assigned(&mut self, body: &[Stmt]) {
        for s in body {
            match &s.kind {
                StmtKind::Assign(v, _) => {
                    self.assigned.insert(*v);
                }
                StmtKind::If(_, a, b) | StmtKind::Try(a, b) => {
                    self.note_assigned(a);
                    self.note_assigned(b);
                }
                StmtKind::Switch(_, cases) => {
                    for (_, body) in cases {
                        self.note_assigned(body);
                    }
                }
                StmtKind::Block(_, b) | StmtKind::Loop(_, b) => self.note_assigned(b),
                StmtKind::Let(..)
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

    // Statements

    fn line(&mut self) {
        self.out.push("\n");
        for _ in 0..self.indent {
            self.out.push("  ");
        }
    }

    /// Notes that what follows comes from `at`.
    fn mark(&mut self, at: At) {
        if at != self.at
            && let Some((line, column)) = at
        {
            self.at = at;
            self.out.op(Op::At { line, column });
        }
    }

    /// The statements of a function.
    fn block_span(&mut self, body: &[Stmt]) -> Result<Span, Ice> {
        let start = self.out.at();
        self.block(body)?;
        Ok(Span {
            start,
            end: self.out.at(),
        })
    }

    /// The lines of `body`, one step deeper.
    fn block(&mut self, body: &[Stmt]) -> Result<(), Ice> {
        self.indent = self.indent.saturating_add(1);
        for s in body {
            self.stmt(s)?;
        }
        self.indent = self.indent.saturating_sub(1);
        Ok(())
    }

    /// `{`, the lines of `body` and `}`.
    fn braces(&mut self, body: &[Stmt]) -> Result<(), Ice> {
        self.out.push("{");
        self.scope(|p| p.block(body))?;
        self.line();
        self.out.push("}");
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), Ice> {
        self.line();
        self.mark(s.at);
        match &s.kind {
            StmtKind::Let(v, value) => {
                let constant = value.is_some() && !self.assigned.contains(v);
                self.out.push(if constant { "const " } else { "let " });
                // A function may name the variable that holds it.
                self.declare(*v)?;
                if let Some(value) = value {
                    self.out.push(" = ");
                    self.expr(value, prec::ANY)?;
                }
                self.out.push(";");
            }
            StmtKind::Assign(v, value) => {
                self.var(*v)?;
                self.out.push(" = ");
                self.expr(value, prec::ANY)?;
                self.out.push(";");
            }
            StmtKind::Store(target, value) => {
                self.expr(target, prec::CALL)?;
                self.out.push(" = ");
                self.expr(value, prec::ANY)?;
                self.out.push(";");
            }
            StmtKind::Expr(Expr::Site(site)) => {
                self.site(site, prec::ANY, true)?;
                self.out.push(";");
            }
            StmtKind::Expr(e) | StmtKind::Panic(e) => {
                self.expr(e, prec::ANY)?;
                self.out.push(";");
            }
            StmtKind::If(c, then, other) => self.branch(c, then, other)?,
            StmtKind::Switch(on, cases) => self.switch(on, cases)?,
            StmtKind::Block(label, body) => {
                let name = self.label(*label);
                self.out.push(&name);
                self.out.push(": ");
                self.braces(body)?;
            }
            StmtKind::Loop(label, body) => {
                if needs_label(body, *label, false, false) {
                    let name = self.label(*label);
                    self.out.push(&name);
                    self.out.push(": ");
                }
                self.out.push("for (;;) ");
                self.targets.push(Target::Loop(*label));
                self.braces(body)?;
                self.targets.pop();
            }
            StmtKind::Break(label) => {
                self.out.push("break");
                if self.targets.last() != Some(&Target::Loop(*label)) {
                    let name = self.label(*label);
                    self.out.push(" ");
                    self.out.push(&name);
                }
                self.out.push(";");
            }
            StmtKind::Continue(label) => {
                self.out.push("continue");
                let inner = self.targets.iter().rev().find(|t| **t != Target::Switch);
                if inner != Some(&Target::Loop(*label)) {
                    let name = self.label(*label);
                    self.out.push(" ");
                    self.out.push(&name);
                }
                self.out.push(";");
            }
            StmtKind::Return(Expr::Undefined) => self.out.push("return;"),
            StmtKind::Return(e) => {
                self.out.push("return ");
                self.expr(e, prec::ANY)?;
                self.out.push(";");
            }
            StmtKind::Throw(e) => {
                self.out.push("throw ");
                self.expr(e, prec::ANY)?;
                self.out.push(";");
            }
            StmtKind::Try(body, catch) => {
                self.out.push("try ");
                self.braces(body)?;
                self.out.push(" catch ($e) ");
                self.braces(catch)?;
            }
        }
        Ok(())
    }

    fn branch(&mut self, c: &Expr, then: &[Stmt], other: &[Stmt]) -> Result<(), Ice> {
        self.out.push("if (");
        self.expr(c, prec::ANY)?;
        self.out.push(") ");
        self.braces(then)?;
        match other {
            [] => Ok(()),
            [
                Stmt {
                    kind: StmtKind::If(c, then, other),
                    at,
                },
            ] => {
                self.out.push(" else ");
                self.mark(*at);
                self.branch(c, then, other)
            }
            _ => {
                self.out.push(" else ");
                self.braces(other)
            }
        }
    }

    fn switch(&mut self, on: &Expr, cases: &[(Vec<Expr>, Vec<Stmt>)]) -> Result<(), Ice> {
        self.out.push("switch (");
        self.expr(on, prec::ANY)?;
        self.out.push(") {");
        self.targets.push(Target::Switch);
        self.indent = self.indent.saturating_add(1);
        for (values, body) in cases {
            if values.is_empty() {
                self.line();
                self.out.push("default:");
            }
            for value in values {
                self.line();
                self.out.push("case ");
                self.expr(value, prec::ANY)?;
                self.out.push(":");
            }
            let braces = body.iter().any(|s| matches!(s.kind, StmtKind::Let(..)));
            if braces {
                self.out.push(" {");
            }
            self.scope(|p| p.block(body))?;
            if !ast::ends(body) {
                self.indent = self.indent.saturating_add(1);
                self.line();
                self.out.push("break;");
                self.indent = self.indent.saturating_sub(1);
            }
            if braces {
                self.line();
                self.out.push("}");
            }
        }
        self.indent = self.indent.saturating_sub(1);
        self.targets.pop();
        self.line();
        self.out.push("}");
        Ok(())
    }

    /// The name of `label`.
    fn label(&mut self, label: Label) -> String {
        let n = self.labels.len().saturating_add(1);
        self.labels
            .entry(label)
            .or_insert_with(|| format!("l{n}"))
            .clone()
    }

    // Expressions

    /// The expression `e` where one of precedence `min` or above can stand.
    fn expr(&mut self, e: &Expr, min: u8) -> Result<(), Ice> {
        if let Expr::Site(site) = e {
            return self.site(site, min, false);
        }
        let open = prec_of(e) < min;
        if open {
            self.out.push("(");
        }
        self.bare(e)?;
        if open {
            self.out.push(")");
        }
        Ok(())
    }

    /// `e` without parentheses around it.
    fn bare(&mut self, e: &Expr) -> Result<(), Ice> {
        match e {
            Expr::Undefined => self.out.push("undefined"),
            Expr::Null => self.out.push("null"),
            Expr::Bool(b) => self.out.push(if *b { "true" } else { "false" }),
            Expr::Num(n) => self.out.push(n),
            Expr::Str(s) => self.out.push(&quoted(s)),
            Expr::Var(v) => self.var(*v)?,
            Expr::Temp => {
                self.uses_temp()?;
                self.out.push("$r");
            }
            Expr::SetTemp(e) => {
                self.uses_temp()?;
                self.out.push("($r = ");
                self.expr(e, prec::ANY)?;
                self.out.push(")");
            }
            Expr::Caught => self.out.push("$e"),
            Expr::Sym(id) => self.out.sym(*id),
            Expr::FnValue(id) => self.out.fn_value(*id),
            Expr::Member(e, name) => {
                self.expr(e, prec::CALL)?;
                self.out.push(".");
                self.out.push(name);
            }
            Expr::Index(e, i) => {
                self.expr(e, prec::CALL)?;
                self.out.push("[");
                self.expr(i, prec::ANY)?;
                self.out.push("]");
            }
            Expr::Un(UnOp::Not, e) => {
                self.out.push("!");
                self.expr(e, prec::UNARY)?;
            }
            Expr::Un(UnOp::Neg, e) => {
                self.out.push("-");
                // Two signs side by side are another operator.
                self.expr(e, prec::CALL)?;
            }
            Expr::Bin(op, a, b) => {
                let p = op.prec();
                self.expr(a, p)?;
                self.out.push(op.text());
                let joins = matches!(op, ast::BinOp::And | ast::BinOp::Or);
                self.expr(b, if joins { p } else { p.saturating_add(1) })?;
            }
            Expr::Cond(parts) => {
                let [c, a, b] = &**parts;
                self.expr(c, prec::COND.saturating_add(1))?;
                self.out.push(" ? ");
                self.expr(a, prec::ASSIGN)?;
                self.out.push(" : ");
                self.expr(b, prec::ASSIGN)?;
            }
            Expr::New(class, args) => {
                self.out.push("new ");
                self.out.sym(*class);
                self.args(args)?;
            }
            Expr::Call(f, args) | Expr::Pure(f, args) => {
                self.expr(f, prec::CALL)?;
                self.args(args)?;
            }
            Expr::Object(fields) => {
                self.out.push("{ ");
                for (n, (name, value)) in fields.iter().enumerate() {
                    if n > 0 {
                        self.out.push(", ");
                    }
                    self.out.push(name);
                    self.out.push(": ");
                    self.expr(value, prec::ANY)?;
                }
                self.out.push(" }");
            }
            Expr::Array(items) => {
                self.out.push("[");
                self.list(items)?;
                self.out.push("]");
            }
            Expr::Func(f) => self.func(f)?,
            Expr::Site(site) => self.site(site, prec::ANY, false)?,
        }
        Ok(())
    }

    fn uses_temp(&mut self) -> Result<(), Ice> {
        self.set_func(self.func, |f| f.temp = true)
    }

    fn args(&mut self, args: &[Expr]) -> Result<(), Ice> {
        self.out.push("(");
        self.list(args)?;
        self.out.push(")");
        Ok(())
    }

    fn list(&mut self, items: &[Expr]) -> Result<(), Ice> {
        for (n, e) in items.iter().enumerate() {
            if n > 0 {
                self.out.push(", ");
            }
            self.expr(e, prec::ANY)?;
        }
        Ok(())
    }

    fn params(&mut self, params: &[Var]) -> Result<Span, Ice> {
        let start = self.out.at();
        for (n, &v) in params.iter().enumerate() {
            if n > 0 {
                self.out.push(", ");
            }
            self.declare(v)?;
        }
        Ok(Span {
            start,
            end: self.out.at(),
        })
    }

    fn func(&mut self, f: &ast::Func) -> Result<(), Ice> {
        self.note_assigned(&f.body);
        self.out.op(Op::Func(f.id));
        let outer = std::mem::replace(&mut self.func, f.id);
        let depth = std::mem::take(&mut self.depth);
        let targets = std::mem::take(&mut self.targets);
        let indent = self.indent;
        self.scope(|p| {
            let params = p.params(&f.params)?;
            let concise = match f.body.as_slice() {
                [
                    Stmt {
                        kind: StmtKind::Return(e),
                        at,
                    },
                ] if *e != Expr::Undefined => Some((e, *at)),
                _ => None,
            };
            let body = if let Some((e, at)) = concise {
                let start = p.out.at();
                p.mark(at);
                // A brace would start the statements of a body.
                let brace = matches!(e, Expr::Object(_));
                p.expr(e, if brace { prec::PRIMARY + 1 } else { prec::ANY })?;
                Span {
                    start,
                    end: p.out.at(),
                }
            } else {
                p.block_span(&f.body)?
            };
            p.set_func(f.id, |func| {
                func.arity = length(f.params.len());
                func.params = params;
                func.body = body;
                func.concise = concise.is_some();
                func.indent = indent;
                func.end = body.end;
            })
        })?;
        self.func = outer;
        self.depth = depth;
        self.targets = targets;
        Ok(())
    }

    /// A call whose form the linker decides.
    fn site(&mut self, s: &ast::Site, prec: u8, unused: bool) -> Result<(), Ice> {
        self.mark(s.at);
        let id = self.sites.len();
        self.out.op(Op::Site(length(id)));
        let depth = self.depth;
        self.sites.push(Site {
            func: self.func,
            callee: Callee::Indirect(Vec::new()),
            callee_ops: Span::default(),
            args: Vec::new(),
            tail: s.tail,
            unused,
            prec,
            depth,
            end: 0,
        });
        let start = self.out.at();
        let callee = match &s.callee {
            ast::Callee::Direct(f) => Callee::Direct(*f),
            ast::Callee::Indirect { callee, known } => {
                self.expr(callee, prec::CALL)?;
                Callee::Indirect(known.clone())
            }
            ast::Callee::Js {
                callee,
                waits,
                calls,
            } => Callee::Js {
                callee: *callee,
                waits: *waits,
                calls: calls.clone(),
            },
        };
        let callee_ops = Span {
            start,
            end: self.out.at(),
        };
        self.depth = depth.saturating_add(length(s.args.len()));
        let mut args = Vec::with_capacity(s.args.len());
        for (n, e) in s.args.iter().enumerate() {
            let start = self.out.at();
            self.expr(e, prec::ANY)?;
            args.push(Arg {
                ops: Span {
                    start,
                    end: self.out.at(),
                },
                atom: e.is_atom(),
                known: s.known.get(n).cloned().unwrap_or_default(),
            });
        }
        self.depth = depth;
        let end = self.out.at();
        let site = self
            .sites
            .get_mut(id)
            .ok_or_else(|| Ice::new("a JS call was lost"))?;
        site.callee = callee;
        site.callee_ops = callee_ops;
        site.args = args;
        site.end = end;
        Ok(())
    }
}

/// The precedence of `e`, but for an [`Expr::Site`], whose form is open.
fn prec_of(e: &Expr) -> u8 {
    match e {
        Expr::Num(n) if n.starts_with('-') => prec::UNARY,
        Expr::Undefined
        | Expr::Null
        | Expr::Bool(_)
        | Expr::Num(_)
        | Expr::Str(_)
        | Expr::Var(_)
        | Expr::Temp
        | Expr::SetTemp(_)
        | Expr::Caught
        | Expr::Sym(_)
        | Expr::FnValue(_)
        | Expr::Object(_)
        | Expr::Array(_)
        | Expr::Site(_) => prec::PRIMARY,
        Expr::Member(..) | Expr::Index(..) | Expr::New(..) | Expr::Call(..) | Expr::Pure(..) => {
            prec::CALL
        }
        Expr::Un(..) => prec::UNARY,
        Expr::Bin(op, ..) => op.prec(),
        Expr::Cond(_) => prec::COND,
        Expr::Func(_) => prec::ASSIGN,
    }
}

/// Whether a jump in the loop `label` must name it: one out of a loop or a
/// `switch` inside it.
fn needs_label(body: &[Stmt], label: Label, in_loop: bool, in_switch: bool) -> bool {
    body.iter().any(|s| match &s.kind {
        StmtKind::Break(l) => *l == label && (in_loop || in_switch),
        StmtKind::Continue(l) => *l == label && in_loop,
        StmtKind::If(_, a, b) | StmtKind::Try(a, b) => {
            needs_label(a, label, in_loop, in_switch) || needs_label(b, label, in_loop, in_switch)
        }
        StmtKind::Switch(_, cases) => cases
            .iter()
            .any(|(_, b)| needs_label(b, label, in_loop, true)),
        StmtKind::Block(_, b) => needs_label(b, label, in_loop, in_switch),
        StmtKind::Loop(_, b) => needs_label(b, label, true, in_switch),
        StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_escaped() {
        assert_eq!(
            quoted("a\"b\\\n\u{1}\u{2028}"),
            "\"a\\\"b\\\\\\n\\u{1}\\u{2028}\""
        );
    }
}
