//! The JS syntax tree that the emitter builds for one item.
//!
//! It holds only the forms that the emitter writes. A call whose form the
//! linker decides is a [`Site`], and a function value written in place is a
//! [`Func`], since the linker also decides whether it is a generator.

use crate::record::{Atom, SymbolId};

/// A variable of an item: a parameter, a local or a temporary. The name is
/// chosen when the item is printed, so that it is free in its scope.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct Var(pub(crate) u32);

/// A label of a block or a loop.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Label(pub(crate) u32);

/// A position in the source: line and column, from 1.
pub(crate) type At = Option<(u32, u32)>;

/// A binary operator, with its precedence in [`BinOp::prec`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BinOp {
    Or,
    And,
    BitOr,
    BitXor,
    BitAnd,
    Same,
    NotSame,
    Lt,
    Le,
    Gt,
    Ge,
    Shl,
    Shr,
    UShr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl BinOp {
    /// The operator as it is written.
    pub(crate) const fn text(self) -> &'static str {
        match self {
            Self::Or => " || ",
            Self::And => " && ",
            Self::BitOr => " | ",
            Self::BitXor => " ^ ",
            Self::BitAnd => " & ",
            Self::Same => " === ",
            Self::NotSame => " !== ",
            Self::Lt => " < ",
            Self::Le => " <= ",
            Self::Gt => " > ",
            Self::Ge => " >= ",
            Self::Shl => " << ",
            Self::Shr => " >> ",
            Self::UShr => " >>> ",
            Self::Add => " + ",
            Self::Sub => " - ",
            Self::Mul => " * ",
            Self::Div => " / ",
            Self::Rem => " % ",
        }
    }

    /// The operator's precedence, on the scale of [`prec`].
    pub(crate) const fn prec(self) -> u8 {
        match self {
            Self::Or => 4,
            Self::And => 5,
            Self::BitOr => 6,
            Self::BitXor => 7,
            Self::BitAnd => 8,
            Self::Same | Self::NotSame => 9,
            Self::Lt | Self::Le | Self::Gt | Self::Ge => 10,
            Self::Shl | Self::Shr | Self::UShr => 11,
            Self::Add | Self::Sub => 12,
            Self::Mul | Self::Div | Self::Rem => 13,
        }
    }
}

/// Precedences of the forms that are no binary operator.
pub(crate) mod prec {
    /// An argument, an initializer: any expression but a comma.
    pub(crate) const ANY: u8 = 2;
    /// `yield`, `yield*`, an assignment and an arrow function.
    pub(crate) const ASSIGN: u8 = 2;
    /// `c ? a : b`.
    pub(crate) const COND: u8 = 3;
    /// A prefix operator.
    pub(crate) const UNARY: u8 = 14;
    /// A call, a member, `new`.
    pub(crate) const CALL: u8 = 17;
    /// A name, a literal, parentheses.
    pub(crate) const PRIMARY: u8 = 18;
}

/// A prefix operator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnOp {
    Not,
    Neg,
}

/// An expression.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Expr {
    Undefined,
    Null,
    Bool(bool),
    /// A number or a `BigInt`, as it is written.
    Num(Box<str>),
    Str(Box<str>),
    Var(Var),
    /// The temporary `$r` of the function, which an expression assigns and
    /// reads again at once.
    Temp,
    /// `($r = e)`.
    SetTemp(Box<Expr>),
    Sym(SymbolId),
    /// The item `.0`, a function, as a function value.
    FnValue(SymbolId),
    Member(Box<Expr>, Box<str>),
    Index(Box<Expr>, Box<Expr>),
    Un(UnOp, Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Cond(Box<[Expr; 3]>),
    New(SymbolId, Vec<Expr>),
    /// A call of a runtime function, which neither suspends nor bounces.
    Call(Box<Expr>, Vec<Expr>),
    /// [`Expr::Call`] of a function without an effect, which may run later
    /// than where it is written, or never.
    Pure(Box<Expr>, Vec<Expr>),
    /// What a `catch` caught: `$e`.
    Caught,
    Object(Vec<(Box<str>, Expr)>),
    Array(Vec<Expr>),
    Site(Box<Site>),
    Func(Box<Func>),
}

impl Expr {
    /// `self.name`.
    pub(crate) fn member(self, name: &str) -> Self {
        Self::Member(Box::new(self), name.into())
    }

    /// `a op b`.
    pub(crate) fn bin(op: BinOp, a: Self, b: Self) -> Self {
        Self::Bin(op, Box::new(a), Box::new(b))
    }

    /// `c ? a : b`.
    pub(crate) fn cond(c: Self, a: Self, b: Self) -> Self {
        Self::Cond(Box::new([c, a, b]))
    }

    /// The number `n`.
    pub(crate) fn int(n: i64) -> Self {
        Self::Num(n.to_string().into())
    }

    /// A call of the runtime function `f`.
    pub(crate) fn call(f: SymbolId, args: Vec<Self>) -> Self {
        Self::Call(Box::new(Self::Sym(f)), args)
    }

    /// A call of the runtime function `f`, which has no effect.
    pub(crate) fn pure(f: SymbolId, args: Vec<Self>) -> Self {
        Self::Pure(Box::new(Self::Sym(f)), args)
    }

    /// Whether evaluating the expression can do more than give a value: call
    /// Cheby code, panic or wait.
    pub(crate) fn has_effect(&self) -> bool {
        if matches!(self, Self::Site(_) | Self::Call(..) | Self::SetTemp(_)) {
            return true;
        }
        let mut found = false;
        self.parts(&mut |e| found = found || e.has_effect());
        found
    }

    /// How many expressions there are in this one, itself included.
    pub(crate) fn size(&self) -> usize {
        let mut n: usize = 1;
        self.parts(&mut |e| n = n.saturating_add(e.size()));
        n
    }

    /// Whether the expression reads `var`, outside the functions in it.
    pub(crate) fn reads(&self, var: Var) -> bool {
        if matches!(self, Self::Var(v) if *v == var) {
            return true;
        }
        let mut found = false;
        self.parts(&mut |e| found = found || e.reads(var));
        found
    }

    /// Whether there is a function written in place in the expression.
    pub(crate) fn has_func(&self) -> bool {
        if matches!(self, Self::Func(_)) {
            return true;
        }
        let mut found = false;
        self.parts(&mut |e| found = found || e.has_func());
        found
    }

    /// The opposite of a condition.
    pub(crate) fn negated(self) -> Self {
        if let Self::Bool(b) = self {
            Self::Bool(!b)
        } else if let Self::Un(UnOp::Not, e) = self {
            *e
        } else if let Self::Bin(BinOp::Same, a, b) = self {
            Self::Bin(BinOp::NotSame, a, b)
        } else if let Self::Bin(BinOp::NotSame, a, b) = self {
            Self::Bin(BinOp::Same, a, b)
        } else {
            Self::Un(UnOp::Not, Box::new(self))
        }
    }

    /// Whether the expression is a name or a literal, which costs nothing
    /// to write twice.
    pub(crate) const fn is_atom(&self) -> bool {
        matches!(
            self,
            Self::Undefined
                | Self::Null
                | Self::Bool(_)
                | Self::Num(_)
                | Self::Str(_)
                | Self::Var(_)
                | Self::Sym(_)
                | Self::FnValue(_)
        )
    }

    /// Calls `f` on each direct part, in evaluation order.
    pub(crate) fn parts<'a>(&'a self, f: &mut dyn FnMut(&'a Self)) {
        match self {
            Self::Undefined
            | Self::Null
            | Self::Bool(_)
            | Self::Num(_)
            | Self::Str(_)
            | Self::Var(_)
            | Self::Temp
            | Self::Caught
            | Self::Sym(_)
            | Self::FnValue(_)
            | Self::Func(_) => {}
            Self::SetTemp(e) | Self::Member(e, _) | Self::Un(_, e) => f(e),
            Self::Index(a, b) | Self::Bin(_, a, b) => {
                f(a);
                f(b);
            }
            Self::Cond(c) => c.iter().for_each(f),
            Self::New(_, args) | Self::Array(args) => args.iter().for_each(f),
            Self::Call(callee, args) | Self::Pure(callee, args) => {
                f(callee);
                args.iter().for_each(f);
            }
            Self::Object(fields) => fields.iter().for_each(|(_, e)| f(e)),
            Self::Site(s) => {
                if let Callee::Indirect { callee, .. } = &s.callee {
                    f(callee);
                }
                s.args.iter().for_each(f);
            }
        }
    }
}

/// A call whose form the linker decides (js-backend.md §5).
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Site {
    pub(crate) callee: Callee,
    pub(crate) args: Vec<Expr>,
    /// What is known of the functions inside each argument.
    pub(crate) known: Vec<Vec<Atom>>,
    /// Whether the call is in tail position, so that it may bounce.
    pub(crate) tail: bool,
    pub(crate) at: At,
}

/// What a [`Site`] calls.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Callee {
    /// A function of the program.
    Direct(SymbolId),
    /// A function value, with what is known of it.
    Indirect { callee: Expr, known: Vec<Atom> },
    /// A function of a JS file.
    Js {
        callee: SymbolId,
        /// Whether it may return the marker of a pending wait.
        waits: bool,
        /// The arguments that it calls before it returns, with their
        /// numbers of parameters.
        calls: Vec<(u32, u32)>,
    },
}

/// A function value written in place.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Func {
    /// Its number in the item ([`crate::record::Func`]).
    pub(crate) id: u32,
    pub(crate) params: Vec<Var>,
    pub(crate) body: Vec<Stmt>,
}

/// A statement.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Stmt {
    pub(crate) kind: StmtKind,
    pub(crate) at: At,
}

/// What a [`Stmt`] does.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum StmtKind {
    /// `let x;`, `let x = e;`, or `const x = e;` when nothing assigns `x`
    /// again.
    Let(Var, Option<Expr>),
    Assign(Var, Expr),
    /// `target = e;`, where the target is a member or an element.
    Store(Expr, Expr),
    Expr(Expr),
    /// A call that never returns.
    Panic(Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    /// `switch (e)`, whose cases never fall into each other. A case with no
    /// values is `default`.
    Switch(Expr, Vec<(Vec<Expr>, Vec<Stmt>)>),
    Block(Label, Vec<Stmt>),
    Loop(Label, Vec<Stmt>),
    Break(Label),
    Continue(Label),
    Return(Expr),
    /// `try { .0 } catch ($e) { .1 }`.
    Try(Vec<Stmt>, Vec<Stmt>),
    /// `throw e;`.
    Throw(Expr),
}

impl StmtKind {
    /// The statement at `at`.
    pub(crate) const fn at(self, at: At) -> Stmt {
        Stmt { kind: self, at }
    }
}

impl StmtKind {
    /// Whether the statement itself, not one inside it, can throw.
    pub(crate) fn has_effect(&self) -> bool {
        match self {
            Self::Let(_, Some(e))
            | Self::Assign(_, e)
            | Self::Expr(e)
            | Self::If(e, ..)
            | Self::Switch(e, _)
            | Self::Return(e) => e.has_effect(),
            Self::Store(a, b) => a.has_effect() || b.has_effect(),
            Self::Panic(_) | Self::Try(..) => true,
            Self::Let(_, None)
            | Self::Block(..)
            | Self::Loop(..)
            | Self::Break(_)
            | Self::Continue(_)
            | Self::Throw(_) => false,
        }
    }

    /// Whether other statements are in the statement.
    pub(crate) const fn is_compound(&self) -> bool {
        matches!(
            self,
            Self::If(..) | Self::Switch(..) | Self::Block(..) | Self::Loop(..) | Self::Try(..)
        )
    }
}

/// Whether control cannot reach the end of `body`.
pub(crate) fn ends(body: &[Stmt]) -> bool {
    body.last().is_some_and(|s| match &s.kind {
        StmtKind::Panic(_)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_) => true,
        StmtKind::If(_, a, b) | StmtKind::Try(a, b) => ends(a) && ends(b),
        StmtKind::Switch(_, cases) => {
            cases.iter().any(|(values, _)| values.is_empty())
                && cases.iter().all(|(_, body)| ends(body))
        }
        StmtKind::Block(label, body) => !breaks(body, *label) && ends(body),
        StmtKind::Loop(label, body) => !breaks(body, *label),
        StmtKind::Let(..) | StmtKind::Assign(..) | StmtKind::Store(..) | StmtKind::Expr(_) => false,
    })
}

/// Whether `body` leaves the block or loop `label` by its name.
pub(crate) fn breaks(body: &[Stmt], label: Label) -> bool {
    body.iter().any(|s| match &s.kind {
        StmtKind::Break(l) => *l == label,
        StmtKind::If(_, a, b) | StmtKind::Try(a, b) => breaks(a, label) || breaks(b, label),
        StmtKind::Switch(_, cases) => cases.iter().any(|(_, b)| breaks(b, label)),
        StmtKind::Block(_, b) | StmtKind::Loop(_, b) => breaks(b, label),
        StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_) => false,
    })
}
