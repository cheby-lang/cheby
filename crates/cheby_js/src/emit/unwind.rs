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
        let var = if let Some(var) = self.owned.var {
            var
        } else {
            let var = self.item.var(Some("$s".into()))?;
            self.owned.var = Some(var);
            var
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
        let mut mirrors: Vec<(Var, Var)> = Vec::new();
        let mut looped = Vec::new();
        variables(&body, false, &mut looped);
        let mut arms: Vec<(i64, Block)> = Vec::new();
        for (n, releases) in states.into_iter().enumerate().skip(1) {
            let n = i64::try_from(n).map_err(|_| Ice::new("too many states"))?;
            let mut arm = Vec::with_capacity(releases.len());
            for mut e in releases {
                if let Expr::Var(v) = &mut e {
                    if looped.contains(v) && mentioned(&body, *v, false) {
                        *v = if let Some((_, mirror)) = mirrors.iter().find(|(of, _)| of == v) {
                            *mirror
                        } else {
                            let mirror = self.item.var(None)?;
                            mirrors.push((*v, mirror));
                            mirror
                        };
                    } else if !shared.contains(v) {
                        shared.push(*v);
                    }
                }
                arm.push(StmtKind::Expr(Expr::call(drop, vec![e])).at(None));
            }
            arms.push((n, arm));
        }
        let mut declared: Vec<Var> = mirrors.iter().map(|&(_, mirror)| mirror).collect();
        for &(v, mirror) in &mirrors {
            copy(&mut body, v, mirror);
        }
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

/// Adds the variables that the loops in `body` declare to `out`. A function
/// value that mentions one means that of its turn of the loop, so the
/// declaration stays where it is, and the `catch` reads a copy.
fn variables(body: &[Stmt], in_loop: bool, out: &mut Vec<Var>) {
    for s in body {
        if let StmtKind::Let(v, _) = s.kind
            && in_loop
        {
            out.push(v);
        }
        let in_loop = in_loop || matches!(s.kind, StmtKind::Loop(..));
        for b in blocks(&s.kind) {
            variables(b, in_loop, out);
        }
    }
}

/// Whether a function value in `body` mentions `v`. `inside` says that
/// `body` is in one.
fn mentioned(body: &[Stmt], v: Var, inside: bool) -> bool {
    fn expr(e: &Expr, v: Var, inside: bool) -> bool {
        if let Expr::Func(f) = e {
            return mentioned(&f.body, v, true);
        }
        let mut found = inside && *e == Expr::Var(v);
        e.parts(&mut |e| found = found || expr(e, v, inside));
        found
    }
    let expr = |e: &Expr| expr(e, v, inside);
    body.iter().any(|s| {
        let here = match &s.kind {
            StmtKind::Let(_, Some(e))
            | StmtKind::Expr(e)
            | StmtKind::Panic(e)
            | StmtKind::If(e, ..)
            | StmtKind::Return(e)
            | StmtKind::Throw(e) => expr(e),
            StmtKind::Assign(to, e) => (inside && *to == v) || expr(e),
            StmtKind::Store(a, b) => expr(a) || expr(b),
            StmtKind::Switch(e, cases) => {
                expr(e) || cases.iter().any(|(values, _)| values.iter().any(expr))
            }
            StmtKind::Let(_, None)
            | StmtKind::Block(..)
            | StmtKind::Loop(..)
            | StmtKind::Break(_)
            | StmtKind::Continue(_)
            | StmtKind::Try(..) => false,
        };
        here || blocks(&s.kind).into_iter().any(|b| mentioned(b, v, inside))
    })
}

/// Gives `mirror` each value that `body` gives `v`.
fn copy(body: &mut Block, v: Var, mirror: Var) {
    for mut s in std::mem::take(body) {
        for b in blocks_mut(&mut s.kind) {
            copy(b, v, mirror);
        }
        let sets =
            matches!(&s.kind, StmtKind::Let(to, Some(_)) | StmtKind::Assign(to, _) if *to == v);
        let at = s.at;
        body.push(s);
        if sets {
            body.push(StmtKind::Assign(mirror, Expr::Var(v)).at(at));
        }
    }
}

/// The statements inside `s`.
fn blocks(s: &StmtKind) -> Vec<&Block> {
    match s {
        StmtKind::If(_, a, b) | StmtKind::Try(a, b) => vec![a, b],
        StmtKind::Switch(_, cases) => cases.iter().map(|(_, b)| b).collect(),
        StmtKind::Block(_, b) | StmtKind::Loop(_, b) => vec![b],
        StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_) => Vec::new(),
    }
}

/// As [`blocks`].
fn blocks_mut(s: &mut StmtKind) -> Vec<&mut Block> {
    match s {
        StmtKind::If(_, a, b) | StmtKind::Try(a, b) => vec![a, b],
        StmtKind::Switch(_, cases) => cases.iter_mut().map(|(_, b)| b).collect(),
        StmtKind::Block(_, b) | StmtKind::Loop(_, b) => vec![b],
        StmtKind::Let(..)
        | StmtKind::Assign(..)
        | StmtKind::Store(..)
        | StmtKind::Expr(_)
        | StmtKind::Panic(_)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Return(_)
        | StmtKind::Throw(_) => Vec::new(),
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
        for b in blocks_mut(&mut s.kind) {
            hoist(b, shared, declared);
        }
    }
}
