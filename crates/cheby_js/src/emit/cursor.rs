//! Loops over a list. A function that takes the first elements of a list and
//! calls itself with the rest becomes a loop that makes a view of the rest
//! each time:
//!
//! ```js
//! const n = xs.n;
//! if (n === 0) return total;
//! total = total + $listAt(xs, 0);
//! xs = $listSlice(xs, 1, n);
//! ```
//!
//! When the loop does nothing else with the list, the list stays and an index
//! moves:
//!
//! ```js
//! const n = xs.n - i;
//! if (n === 0) return total;
//! total = total + $listAt(xs, i);
//! i = i + 1;
//! ```

use cheby_iface::Ice;

use crate::ast::{BinOp, Callee, Expr, Stmt, StmtKind, Var};
use crate::emit::{Block, ItemCx};
use crate::record::SymbolId;

/// The runtime functions that take a list apart.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lists {
    pub(super) at: SymbolId,
    pub(super) slice: SymbolId,
}

/// Gives the loops of the function `body` that go over a list an index.
pub(super) fn lists(body: &mut Block, lists: Lists, item: &mut ItemCx) -> Result<(), Ice> {
    let mut found = Vec::new();
    candidates(body, lists, &mut found);
    for list in found {
        // The loop has every read of the list, or what follows it would need
        // the rest of the list.
        let all = reads(body, list);
        let Some(inside) = loop_of(body, list, lists) else {
            continue;
        };
        if all == reads(inside, list) && fits(inside, list, lists) {
            let index = item.var(Some("i".into()))?;
            rewrite(body, list, index, lists);
        }
    }
    Ok(())
}

/// The blocks directly inside `s`.
fn blocks(s: &Stmt) -> Vec<&Block> {
    match &s.kind {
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

/// [`blocks`], to change.
fn blocks_mut(s: &mut Stmt) -> Vec<&mut Block> {
    match &mut s.kind {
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

/// The expressions of `s` itself.
fn exprs(s: &Stmt) -> Vec<&Expr> {
    match &s.kind {
        StmtKind::Let(_, Some(e))
        | StmtKind::Assign(_, e)
        | StmtKind::Expr(e)
        | StmtKind::Panic(e)
        | StmtKind::If(e, ..)
        | StmtKind::Return(e)
        | StmtKind::Throw(e) => vec![e],
        StmtKind::Store(a, b) => vec![a, b],
        StmtKind::Switch(on, cases) => std::iter::once(on)
            .chain(cases.iter().flat_map(|(values, _)| values))
            .collect(),
        StmtKind::Let(_, None)
        | StmtKind::Block(..)
        | StmtKind::Loop(..)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Try(..) => Vec::new(),
    }
}

/// [`exprs`], to change.
fn exprs_mut(s: &mut Stmt) -> Vec<&mut Expr> {
    match &mut s.kind {
        StmtKind::Let(_, Some(e))
        | StmtKind::Assign(_, e)
        | StmtKind::Expr(e)
        | StmtKind::Panic(e)
        | StmtKind::If(e, ..)
        | StmtKind::Return(e)
        | StmtKind::Throw(e) => vec![e],
        StmtKind::Store(a, b) => vec![a, b],
        StmtKind::Switch(on, cases) => std::iter::once(on)
            .chain(cases.iter_mut().flat_map(|(values, _)| values))
            .collect(),
        StmtKind::Let(_, None)
        | StmtKind::Block(..)
        | StmtKind::Loop(..)
        | StmtKind::Break(_)
        | StmtKind::Continue(_)
        | StmtKind::Try(..) => Vec::new(),
    }
}

/// How often `e` reads `v`, also in the functions inside it.
fn count(e: &Expr, v: Var) -> usize {
    let mut n = if let Expr::Func(f) = e {
        reads(&f.body, v)
    } else {
        usize::from(*e == Expr::Var(v))
    };
    e.parts(&mut |part| n = n.saturating_add(count(part, v)));
    n
}

/// How often `body` reads `v`.
fn reads(body: &Block, v: Var) -> usize {
    body.iter()
        .map(|s| {
            let own = exprs(s).into_iter().map(|e| count(e, v));
            let inner = blocks(s).into_iter().map(|b| reads(b, v));
            own.chain(inner).fold(0, usize::saturating_add)
        })
        .fold(0, usize::saturating_add)
}

/// For `list = $listSlice(list, k, end)`, the list, `k`, which is more than
/// zero, and `end`.
fn step(s: &Stmt, lists: Lists) -> Option<(Var, i64, &Expr)> {
    let StmtKind::Assign(v, Expr::Pure(f, args)) = &s.kind else {
        return None;
    };
    let [Expr::Var(list), Expr::Num(k), end] = args.as_slice() else {
        return None;
    };
    let k: i64 = k.parse().ok()?;
    (**f == Expr::Sym(lists.slice) && v == list && k > 0).then_some((*v, k, end))
}

/// The variables that some loop in `body` steps over, each once.
fn candidates(body: &Block, lists: Lists, found: &mut Vec<Var>) {
    for s in body {
        if let Some((v, _, _)) = step(s, lists)
            && !found.contains(&v)
        {
            found.push(v);
        }
        for b in blocks(s) {
            candidates(b, lists, found);
        }
    }
}

/// Whether `body` steps over `list`.
fn steps(body: &Block, list: Var, lists: Lists) -> bool {
    body.iter().any(|s| {
        step(s, lists).is_some_and(|(v, _, _)| v == list)
            || blocks(s).into_iter().any(|b| steps(b, list, lists))
    })
}

/// The outermost loop in `body` that steps over `list`.
fn loop_of(body: &Block, list: Var, lists: Lists) -> Option<&Block> {
    body.iter().find_map(|s| {
        if let StmtKind::Loop(_, b) = &s.kind
            && steps(b, list, lists)
        {
            return Some(b);
        }
        blocks(s).into_iter().find_map(|b| loop_of(b, list, lists))
    })
}

/// Whether an index can do for the steps over `list` in the loop `body`.
fn fits(body: &Block, list: Var, lists: Lists) -> bool {
    let mut lengths = Vec::new();
    names_of_length(body, list, &mut lengths);
    only_steps(body, list, lists, &lengths)
}

fn is_length(e: &Expr, list: Var) -> bool {
    matches!(e, Expr::Member(of, name) if **of == Expr::Var(list) && &**name == "n")
}

/// The constants in `body` that are the length of `list`.
fn names_of_length(body: &Block, list: Var, out: &mut Vec<Var>) {
    for s in body {
        if let StmtKind::Let(v, Some(e)) = &s.kind
            && is_length(e, list)
        {
            out.push(*v);
        }
        for b in blocks(s) {
            names_of_length(b, list, out);
        }
    }
}

fn only_steps(body: &Block, list: Var, lists: Lists, lengths: &[Var]) -> bool {
    body.iter().all(|s| {
        own_fits(s, list, lists, lengths)
            && blocks(s)
                .into_iter()
                .all(|b| only_steps(b, list, lists, lengths))
    })
}

/// [`only_steps`] for `s` without the blocks in it.
fn own_fits(s: &Stmt, list: Var, lists: Lists, lengths: &[Var]) -> bool {
    if let StmtKind::Let(v, _) = &s.kind
        && *v == list
    {
        return false;
    }
    if let StmtKind::Assign(v, _) = &s.kind {
        // A name of the length is one value in each round.
        if lengths.contains(v) {
            return false;
        }
        if *v == list {
            return step(s, lists).is_some_and(|(_, _, end)| {
                is_length(end, list) || matches!(end, Expr::Var(n) if lengths.contains(n))
            });
        }
    }
    // The end of the loop can make the rest of the list.
    if let StmtKind::Return(e) = &s.kind {
        return !in_func(e, list);
    }
    exprs(s).into_iter().all(|e| only_parts(e, list, lists))
}

/// Whether a function inside `e` reads `v`.
fn in_func(e: &Expr, v: Var) -> bool {
    if matches!(e, Expr::Func(_)) {
        return count(e, v) > 0;
    }
    let mut found = false;
    e.parts(&mut |part| found = found || in_func(part, v));
    found
}

/// Whether `e` reads only elements of `list` and its length.
fn only_parts(e: &Expr, list: Var, lists: Lists) -> bool {
    if is_length(e, list) {
        return true;
    }
    if *e == Expr::Var(list) || matches!(e, Expr::Func(_)) {
        return count(e, list) == 0;
    }
    if let Expr::Pure(f, args) = e
        && **f == Expr::Sym(lists.at)
        && let [Expr::Var(_), at] = args.as_slice()
    {
        return only_parts(at, list, lists);
    }
    let mut fits = true;
    e.parts(&mut |part| fits = fits && only_parts(part, list, lists));
    fits
}

/// Gives the outermost loop in `body` that steps over `list` the variable
/// `index`.
fn rewrite(body: &mut Block, list: Var, index: Var, lists: Lists) -> bool {
    for n in 0..body.len() {
        let Some(s) = body.get_mut(n) else {
            break;
        };
        if let StmtKind::Loop(_, b) = &mut s.kind
            && steps(b, list, lists)
        {
            moved(b, list, index, lists);
            let at = s.at;
            body.insert(n, StmtKind::Let(index, Some(Expr::int(0))).at(at));
            return true;
        }
        for b in blocks_mut(s) {
            if rewrite(b, list, index, lists) {
                return true;
            }
        }
    }
    false
}

fn moved(body: &mut Block, list: Var, index: Var, lists: Lists) {
    for s in body {
        if let Some((v, k, _)) = step(s, lists)
            && v == list
        {
            let next = Expr::bin(BinOp::Add, Expr::Var(index), Expr::int(k));
            s.kind = StmtKind::Assign(index, next);
            continue;
        }
        for e in exprs_mut(s) {
            offset(e, list, index, lists);
        }
        for b in blocks_mut(s) {
            moved(b, list, index, lists);
        }
    }
}

/// Makes `e` read what it read of `list` from `index` on.
fn offset(e: &mut Expr, list: Var, index: Var, lists: Lists) {
    if is_length(e, list) {
        let length = std::mem::replace(e, Expr::Undefined);
        *e = Expr::bin(BinOp::Sub, length, Expr::Var(index));
        return;
    }
    match e {
        Expr::Var(v) if *v == list => {
            let whole = Expr::Var(list);
            let length = whole.clone().member("n");
            *e = Expr::pure(lists.slice, vec![whole, Expr::Var(index), length]);
        }
        Expr::Pure(f, args) if **f == Expr::Sym(lists.at) => {
            if let [Expr::Var(v), at] = args.as_mut_slice()
                && *v == list
            {
                offset(at, list, index, lists);
                let place = std::mem::replace(at, Expr::Undefined);
                *at = if place == Expr::int(0) {
                    Expr::Var(index)
                } else {
                    Expr::bin(BinOp::Add, Expr::Var(index), place)
                };
            } else {
                for a in args {
                    offset(a, list, index, lists);
                }
            }
        }
        Expr::SetTemp(a) | Expr::Member(a, _) | Expr::Un(_, a) => offset(a, list, index, lists),
        Expr::Index(a, b) | Expr::Bin(_, a, b) => {
            offset(a, list, index, lists);
            offset(b, list, index, lists);
        }
        Expr::Cond(parts) => {
            for a in parts.iter_mut() {
                offset(a, list, index, lists);
            }
        }
        Expr::New(_, args) | Expr::Array(args) => {
            for a in args {
                offset(a, list, index, lists);
            }
        }
        Expr::Call(f, args) | Expr::Pure(f, args) => {
            offset(f, list, index, lists);
            for a in args {
                offset(a, list, index, lists);
            }
        }
        Expr::Object(fields) => {
            for (_, a) in fields {
                offset(a, list, index, lists);
            }
        }
        Expr::Site(site) => {
            if let Callee::Indirect { callee, .. } = &mut site.callee {
                offset(callee, list, index, lists);
            }
            for a in &mut site.args {
                offset(a, list, index, lists);
            }
        }
        Expr::Undefined
        | Expr::Null
        | Expr::Bool(_)
        | Expr::Num(_)
        | Expr::Str(_)
        | Expr::Var(_)
        | Expr::Temp
        | Expr::Caught
        | Expr::Sym(_)
        | Expr::FnValue(_)
        | Expr::Func(_) => {}
    }
}
