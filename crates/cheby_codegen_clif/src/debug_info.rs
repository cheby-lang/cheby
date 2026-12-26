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
//! type; where two such bindings both have a place, the later one wins.
//! A binding of the name with another type is left out, since a variable has
//! one type.
//!
//! A binding of a constant has the constant in place of labels (D-3227):
//! constant propagation and Cranelift put a constant into the code that uses
//! it, so nothing holds it from its `let` to its last use. It has its value
//! wherever the binding is in scope ([`cheby_mir::VarScope`]), by the source
//! position of the code. Names are not shadowed (§5.2.3), so the scopes of
//! one name lie apart.

use std::borrow::Cow;

use cheby_mir::{Const, DebugVar, Function, MirModule, Pos, PosRef, VarScope};

use crate::CompiledFunction;
use crate::decls::{ConstObject, Decls};
use crate::record::{FunctionDebug, RecordScope, RecordVar, VarLoc, VarRange};

/// The debug info of `function` of `unit`, compiled to `code`. A data object
/// that is a variable's place is named by its id in the module
/// ([`crate::record::RecordingModule::set_debug`] makes it the symbol's).
pub(crate) fn function_debug(
    unit: &MirModule,
    function: &Function,
    decls: &Decls,
    code: &CompiledFunction,
) -> FunctionDebug {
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
        .map_or_else(Vec::new, |labels| {
            let code = Code {
                labels,
                pieces: pieces(
                    |bits| positions.get(PosRef::from_bits(bits)),
                    &code.srclocs,
                    u32::try_from(code.bytes.len()).unwrap_or(u32::MAX),
                ),
            };
            vars(function, &code, |constant| {
                constant_place(unit, function, decls, constant)
            })
        });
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

/// Where the constant `constant` of `function` is to be found (D-3227), and
/// `None` for one that is no value of a program or that nothing declared.
fn constant_place(
    unit: &MirModule,
    function: &Function,
    decls: &Decls,
    constant: &Const,
) -> Option<VarLoc> {
    match constant {
        Const::Int(value) => Some(VarLoc::Const(value.cast_unsigned())),
        Const::Float(bits) | Const::Sized { bits, .. } => Some(VarLoc::Const(*bits)),
        Const::Bool(value) => Some(VarLoc::Const(u64::from(*value))),
        Const::Str(_)
        | Const::Nil
        | Const::StaticCtor(_)
        | Const::FnValue(_)
        | Const::EmptyList
        | Const::Static(_)
        | Const::BuiltinDesc(_)
        | Const::ErrNil => match decls.constant_object(unit, function.key, constant) {
            Ok(Some(ConstObject::Generated(data))) => Some(VarLoc::Object(data.as_u32())),
            Ok(Some(ConstObject::Imported(word))) => Some(VarLoc::Word(word.as_u32())),
            Ok(None) | Err(_) => None,
        },
        Const::Code(_) | Const::Ctx => None,
    }
}

/// What the places of a function's variables are read from.
struct Code<'a> {
    /// The ranges of its labeled locals, sorted by local.
    labels: &'a [(u32, Vec<VarRange>)],
    pieces: Vec<Piece>,
}

/// A stretch of code with one source position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub start: u32,
    pub end: u32,
    /// `None` before the first position.
    pub pos: Option<Pos>,
}

/// The code of `len` bytes whose source locations are `srclocs`, sorted, cut
/// where the position that `position` gives changes. Code without one has
/// that of the code before it, as in a line table.
pub(crate) fn pieces(
    position: impl Fn(u32) -> Option<Pos>,
    srclocs: &[(u32, u32)],
    len: u32,
) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut last = Piece {
        start: 0,
        end: len,
        pos: None,
    };
    for &(offset, bits) in srclocs {
        let Some(pos) = position(bits) else {
            continue;
        };
        if last.pos == Some(pos) || offset >= len {
            continue;
        }
        if last.start < offset {
            out.push(Piece {
                end: offset,
                ..last
            });
        }
        last = Piece {
            start: last.start.max(offset),
            end: len,
            pos: Some(pos),
        };
    }
    if last.start < len {
        out.push(last);
    }
    out
}

/// The variables of `function` (module documentation), whose code is `code`.
/// `constant` gives the place of a constant.
fn vars(
    function: &Function,
    code: &Code<'_>,
    constant: impl Fn(&Const) -> Option<VarLoc>,
) -> Vec<RecordVar> {
    let ranges_of = |var: &DebugVar| {
        if let Some(loc) = var.constant.as_ref().and_then(&constant) {
            return Cow::Owned(in_scope(&code.pieces, var.scope, loc));
        }
        let ranges = code
            .labels
            .binary_search_by_key(&var.local.as_u32(), |&(l, _)| l)
            .ok()
            .and_then(|i| code.labels.get(i))
            .map_or(&[][..], |(_, r)| r.as_slice());
        Cow::Borrowed(ranges)
    };
    let repr_of = |local: cheby_mir::Local| function.local(local).ok().map(|d| d.repr);
    let mut out: Vec<RecordVar> = Vec::new();
    let mut bindings: Vec<Vec<Cow<'_, [VarRange]>>> = Vec::new();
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
                list.push(ranges_of(var));
            }
        } else {
            out.push(RecordVar {
                name: var.name.to_string(),
                ty: var.ty.to_string(),
                repr,
                param,
                ranges: Vec::new(),
            });
            bindings.push(vec![ranges_of(var)]);
        }
    }
    for (var, list) in out.iter_mut().zip(&bindings) {
        let list: Vec<&[VarRange]> = list.iter().map(AsRef::as_ref).collect();
        var.ranges = merge(&list);
    }
    out
}

/// The code that `scope` sees, with the place `loc` in all of it.
pub(crate) fn in_scope(pieces: &[Piece], scope: VarScope, loc: VarLoc) -> Vec<VarRange> {
    let seen = |piece: &&Piece| piece.pos.is_some_and(|pos| scope.contains(pos));
    join(pieces.iter().filter(seen).map(|piece| VarRange {
        start: piece.start,
        end: piece.end,
        loc,
    }))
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
