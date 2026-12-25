//! What full debug info adds to a function's rows (D-2481): the inline
//! scopes of release code and where their code lies (D-2607, D-2645),
//! and the variables of debug code with where they live (D-2646), as a
//! code record keeps them ([`crate::record::FunctionDebug`]).
//!
//! The scopes come from the function's MIR positions, and where their
//! code lies from the source locations of its compiled code, whose bits
//! name the positions. A variable is a name the function's own code
//! binds ([`cheby_mir::Positions::vars`]): one per name, with the type and
//! representation of its first binding. Its places come from Cranelift's
//! value labels, one per local that holds a binding of the name with that
//! type; where two such bindings both have a place, the later one wins,
//! as a shadowing `let` hides the one before it. A binding of the name
//! with another type is left out, since a variable has one type.

use cheby_mir::{Function, PosRef};

use crate::CompiledFunction;
use crate::record::{FunctionDebug, RecordScope, RecordVar, VarRange};

/// The debug info of `function`, compiled to `code`.
pub(crate) fn function_debug(function: &Function, code: &CompiledFunction) -> FunctionDebug {
    let positions = &function.positions;
    let scopes = positions
        .scopes
        .iter()
        .map(|s| RecordScope {
            name: s.name.to_string(),
            parent: s.parent.bits(),
            call: s.call.as_deref().map(str::to_owned),
            tail: s.tail,
        })
        .collect();
    let scope_rows = if positions.scopes.is_empty() {
        Vec::new()
    } else {
        scope_rows(
            |bits| positions.scope(PosRef::from_bits(bits)).bits(),
            &code.srclocs,
        )
    };
    let vars = code
        .value_labels
        .as_deref()
        .map_or_else(Vec::new, |labels| vars(function, labels));
    FunctionDebug {
        scopes,
        scope_rows,
        vars,
    }
}

/// The scope rows of code whose source locations are `srclocs` (sorted,
/// as [`CompiledFunction::srclocs`]): a row where the scope changes,
/// starting from the function's own code at offset 0. `scope` gives the
/// scope of a location's bits.
pub(crate) fn scope_rows(scope: impl Fn(u32) -> u32, srclocs: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut rows: Vec<(u32, u32)> = Vec::new();
    for &(offset, bits) in srclocs {
        let s = scope(bits);
        // An empty range at the same offset gives way to the next one.
        if rows.last().is_some_and(|&(o, _)| o == offset) {
            rows.pop();
        }
        let current = rows.last().map_or(0, |&(_, s)| s);
        if current != s {
            rows.push((offset, s));
        }
    }
    rows
}

/// The variables of `function` (module documentation), from the ranges
/// of its labeled locals, `labels` (sorted by local).
fn vars(function: &Function, labels: &[(u32, Vec<VarRange>)]) -> Vec<RecordVar> {
    let ranges_of = |local: cheby_mir::Local| {
        labels
            .binary_search_by_key(&local.as_u32(), |&(l, _)| l)
            .ok()
            .and_then(|i| labels.get(i))
            .map_or(&[][..], |(_, r)| r.as_slice())
    };
    let repr_of = |local: cheby_mir::Local| function.local(local).ok().map(|d| d.repr);
    let mut out: Vec<RecordVar> = Vec::new();
    let mut bindings: Vec<Vec<&[VarRange]>> = Vec::new();
    for var in &function.positions.vars {
        let Some(repr) = repr_of(var.local) else {
            continue;
        };
        let param = function.params.contains(&var.local);
        if let Some(i) = out.iter().position(|v| *v.name == *var.name) {
            let (Some(first), Some(list)) = (out.get_mut(i), bindings.get_mut(i)) else {
                continue;
            };
            if first.repr == repr && *first.ty == *var.ty {
                first.param |= param;
                list.push(ranges_of(var.local));
            }
        } else {
            out.push(RecordVar {
                name: var.name.to_string(),
                ty: var.ty.to_string(),
                repr,
                param,
                ranges: Vec::new(),
            });
            bindings.push(vec![ranges_of(var.local)]);
        }
    }
    for (var, list) in out.iter_mut().zip(&bindings) {
        var.ranges = merge(list);
    }
    out
}

/// One list of ranges, apart and sorted, from the ranges of several
/// bindings in binding order: at each offset, the place of the last
/// binding that has one there. Adjacent ranges of one place join.
pub(crate) fn merge(bindings: &[&[VarRange]]) -> Vec<VarRange> {
    if let [only] = bindings {
        return join(only.iter().copied());
    }
    let mut cuts: Vec<u32> = bindings
        .iter()
        .flat_map(|b| b.iter().flat_map(|r| [r.start, r.end]))
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut pieces = Vec::new();
    for pair in cuts.windows(2) {
        let &[start, end] = pair else {
            continue;
        };
        let winner = bindings
            .iter()
            .rev()
            .find_map(|b| b.iter().find(|r| r.start <= start && end <= r.end));
        if let Some(r) = winner {
            pieces.push(VarRange {
                start,
                end,
                loc: r.loc,
            });
        }
    }
    join(pieces.into_iter())
}

/// `ranges`, sorted, with each range that starts where the one before ends
/// in the same place joined to it, and each overlap cut from the later
/// one.
fn join(ranges: impl Iterator<Item = VarRange>) -> Vec<VarRange> {
    let mut out: Vec<VarRange> = Vec::new();
    for mut r in ranges {
        if let Some(last) = out.last_mut() {
            if last.end == r.start && last.loc == r.loc {
                last.end = r.end;
                continue;
            }
            r.start = r.start.max(last.end);
            if r.start >= r.end {
                continue;
            }
        }
        out.push(r);
    }
    out
}
