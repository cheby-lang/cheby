//! What a function releases when something in it throws (js-backend.md §7).
//!
//! The variable `$s` says what the function owns. It is set before code that
//! can throw, when that changed, and one `catch` around the function releases
//! by it:
//!
//! ```js
//! let $s = 0, x;
//! try {
//!   x = open(path);
//!   $s = 1;
//!   read(x);
//!   …
//! } catch ($e) {
//!   if ($s === 1) { $drop(x); }
//!   throw $e;
//! }
//! ```

use cheby_iface::Ice;
use cheby_mir::BlockId;

use crate::ast::{BinOp, Expr, Stmt, StmtKind, Var};
use crate::emit::Block;
use crate::emit::build::{Builder, Val};

/// What is owned at each place of a function.
#[derive(Debug, Default)]
pub(super) struct Owned {
    /// What each state releases. The state 0 releases nothing.
    states: Vec<Vec<Expr>>,
    /// The state of the effects that are not written yet.
    pub(super) now: usize,
    /// The state that `$s` holds here, if one is known.
    pub(super) written: Option<usize>,
    var: Option<Var>,
}

impl Owned {
    pub(super) fn new() -> Self {
        Self {
            states: vec![Vec::new()],
            written: Some(0),
            ..Self::default()
        }
    }
}

impl Builder<'_, '_> {
    /// Notes that an effect comes next, which unwinds through `pad`.
    pub(super) fn owns(&mut self, source: usize, pad: Option<BlockId>) -> Result<(), Ice> {
        if !self.cfg.releases() {
            return Ok(());
        }
        let mut releases = Vec::new();
        for l in self.cfg.released(source, pad)? {
            if self.this == Some(l) {
                self.names_itself = true;
            }
            match self.vals.get(l) {
                Some(Val::Atom(e)) => releases.push(e.clone()),
                _ => return Err(Ice::new(format!("_{l} is released without a variable"))),
            }
        }
        let known = self.owned.states.iter().position(|s| *s == releases);
        let state = known.unwrap_or(self.owned.states.len());
        if known.is_none() {
            self.owned.states.push(releases);
        }
        if state != self.owned.now {
            self.flush()?;
            self.owned.now = state;
        }
        Ok(())
    }

    /// Sets `$s` for an effect that is written next.
    pub(super) fn announce(&mut self) -> Result<(), Ice> {
        if !self.cfg.releases() || self.owned.written == Some(self.owned.now) {
            return Ok(());
        }
        let var = match self.owned.var {
            Some(var) => var,
            None => {
                let var = self.item.var(Some("$s".into()))?;
                self.owned.var = Some(var);
                var
            }
        };
        let state = i64::try_from(self.owned.now).unwrap_or(i64::MAX);
        self.out
            .push(StmtKind::Assign(var, Expr::int(state)).at(self.at));
        self.owned.written = Some(self.owned.now);
        Ok(())
    }

    /// `body`, the statements of the whole function, in a `try` when something
    /// in it owns a handle.
    pub(super) fn guarded(&mut self, mut body: Block) -> Result<Block, Ice> {
        let states = std::mem::take(&mut self.owned.states);
        let Some(var) = self.owned.var else {
            return Ok(body);
        };
        let drop = self.cx.rt("$drop")?;
        let mut shared = Vec::new();
        let mut arms: Vec<(i64, Block)> = Vec::new();
        for (n, releases) in states.into_iter().enumerate().skip(1) {
            let n = i64::try_from(n).map_err(|_| Ice::new("too many states"))?;
            let mut arm = Vec::with_capacity(releases.len());
            for e in releases {
                if let Expr::Var(v) = e
                    && !shared.contains(&v)
                {
                    shared.push(v);
                }
                arm.push(StmtKind::Expr(Expr::call(drop, vec![e])).at(None));
            }
            arms.push((n, arm));
        }
        let mut declared = Vec::new();
        hoist(&mut body, &shared, &mut declared);
        let mut out: Block = declared
            .into_iter()
            .map(|v| StmtKind::Let(v, None).at(None))
            .collect();
        out.push(StmtKind::Let(var, Some(Expr::int(0))).at(None));
        let on = Expr::Var(var);
        let release = match <[(i64, Block); 1]>::try_from(arms) {
            Ok([(n, arm)]) => {
                StmtKind::If(Expr::bin(BinOp::Same, on, Expr::int(n)), arm, Vec::new())
            }
            Err(arms) => StmtKind::Switch(
                on,
                arms.into_iter()
                    .map(|(n, arm)| (vec![Expr::int(n)], arm))
                    .collect(),
            ),
        };
        let catch = vec![release.at(None), StmtKind::Throw(Expr::Caught).at(None)];
        out.push(StmtKind::Try(body, catch).at(None));
        Ok(out)
    }
}

/// Makes the declarations of `shared` in `body` assignments, and gives the
/// variables that it declared.
fn hoist(body: &mut Block, shared: &[Var], declared: &mut Vec<Var>) {
    let mut note = |v: Var| {
        if !declared.contains(&v) {
            declared.push(v);
        }
    };
    body.retain_mut(|s| match &mut s.kind {
        StmtKind::Let(v, value) if shared.contains(v) => {
            note(*v);
            match value.take() {
                Some(e) => {
                    s.kind = StmtKind::Assign(*v, e);
                    true
                }
                None => false,
            }
        }
        StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::If(..)
        | StmtKind::Switch(..)
        | StmtKind::Block(..)
        | StmtKind::Loop(..)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Try(..)
        | StmtKind::Throw(_) => true,
    });
    for s in body {
        inner(s, shared, declared);
    }
}

/// [`hoist`] in the parts of `s`.
fn inner(s: &mut Stmt, shared: &[Var], declared: &mut Vec<Var>) {
    match &mut s.kind {
        StmtKind::If(_, a, b) | StmtKind::Try(a, b) => {
            hoist(a, shared, declared);
            hoist(b, shared, declared);
        }
        StmtKind::Switch(_, cases) => {
            for (_, b) in cases {
                hoist(b, shared, declared);
            }
        }
        StmtKind::Block(_, b) | StmtKind::Loop(_, b) => hoist(b, shared, declared),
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
