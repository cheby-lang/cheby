//! The release profile's inliner (design T5, T6, T8): a callee's body
//! copied into its caller at a direct call, inside one unit or from
//! another unit's export ([`crate::export`]).
//!
//! The inliner runs on lowered MIR ([`crate::Stage::Lowered`]), after
//! lowering and before borrowing inference and reference counting, in a
//! release build with the `inline` lever on ([`optimize`]). The MIR then
//! holds no counts, no reuse tokens and no unwind edges, so every later
//! pass sees the merged function as if lowering had written it, and
//! borrowing is inferred over the inlined bodies.
//!
//! # The splice ([`splice`])
//!
//! - **The call.** At a call in a statement the block is split there: its
//!   first part jumps into the copied body, and the rest of the block
//!   becomes a continuation block whose one parameter is the call's result
//!   local. A callee `return op` becomes a jump to the continuation with
//!   `op`, and a callee tail call becomes a call and that jump, so the stack
//!   depth is what it was: the callee's frame used to be replaced by its
//!   tail callee's. At a tail call, returns stay returns and tail calls stay
//!   tail calls (D-015).
//! - **Parameters.** Each one stands for its argument operand directly, so
//!   no move appears and counting sees the caller's values, which are then
//!   released at the last use in the copied body, as the callee released
//!   them. A constant argument that the body uses where only a local may
//!   stand (a field read's base, an indirect callee) gets a local first,
//!   `_n = use const`, as lowering writes one. A counted argument that the
//!   body never uses is moved into a local at the call, which counting
//!   releases there, where the callee's entry released it: a handle's drop
//!   function runs at the same point (D-205).
//! - **Strings, call locations and positions.** The body's strings join the
//!   caller's table, so a panic keeps its location text. A copied call keeps
//!   its own call location (D-856); one without, and a callee tail call
//!   that became a call, take the inlined call's. A body of package `std`
//!   copied into a function outside it (user code, or a module's tests,
//!   which are located as user code is, D-870) gives every copied call the
//!   inlined call's location instead ([`CopiedLocs::AtCall`], D-2099): a
//!   kernel publishes the frame of the `@external` wrapper it is called
//!   from, which is never inlined, and the report's walk from it finds that
//!   copied call's return address in the user's function, so a handle
//!   panic, a deadlock line, a world line and a `(spawned at …)` place
//!   name the user's call, as they do when the std function keeps its
//!   frame. A body copied at the second level (`Scan::Other`) takes the
//!   location its call was given, the user's. Today std's code units
//!   record no call location (D-870), so a copied std call has none of its
//!   own and [`CopiedLocs::Own`] would give the same result: the rule is a
//!   guard for the day std records them. The call locations stay
//!   sorted by local, as code generation searches them. With
//!   [`CopiedPositions::Own`] the body's source positions join the caller's
//!   table, which is right when both are in one file (D-938); with
//!   [`CopiedPositions::AtCall`] every copied statement takes the call's
//!   position.
//! - **Sites.** Inlined statements record no site for `--reuse-report`
//!   (D-717), and the call's result is no call's result any more, so the
//!   report describes the caller's own expressions after inlining.
//! - **Everything else** (callee declarations, layouts, statics, closures,
//!   constants) is shared: a body of the same unit names the same defs,
//!   statics and functions. A body from another unit is brought into the
//!   caller's unit first ([`optimize_across`]): its statics, closures and
//!   shared functions join the unit, and the unit's callee declarations,
//!   foreign layouts and names are computed again. A constant stays a
//!   read of its slot.
//!
//! An inlined body that tail-calls the caller calls the caller itself, so
//! code generation's loop jump for a self tail call stays right wherever
//! the call came from. The selection never inlines a function in a cycle,
//! so here no body calls its caller.
//!
//! A splice in [`optimize`] makes the copied code an inline scope of the
//! host ([`crate::positions::InlineScope`], D-2607): the callee's display
//! name (D-1041), the call's location, whether the call was a tail call and
//! whether the callee's calls are located ([`Frame`]). Every copied
//! statement's position names that scope, or the copy of one of the
//! callee's own scopes inside it, so a body keeps the frames of what was
//! inlined into it before. A callee tail call that the splice makes a call
//! belongs to the call's scope instead, since in the callee it replaced the
//! callee's frame (D-015). Code generation records each call's scope in the
//! call-site map, and a backtrace shows the frames of the scopes as the
//! calls would have made them (D-2606). Panic messages and their locations
//! stay exact. A closure copied from another unit's body keeps the name of
//! the function it was written in ([`Function::copied_from`], D-2019,
//! refining D-1234), though its key is the host's.
//!
//! # The selection ([`optimize`])
//!
//! - A callee is a top-level function of the unit ([`FnKey::Item`]) that is
//!   in no cycle of the unit's call graph (every loop in Cheby is one), is
//!   not `precounted`, names no continuation and no fiber context, makes no
//!   blocking foreign call and passes no counted parameter of its own to a
//!   foreign function (the shape of an `@external` wrapper, whose kernel
//!   must see the counts the wrapper gives it, D-525), and is not one of
//!   std's waits that keep their caller's frame (`crate::waits::WAITS`,
//!   D-861, D-1059). The other std functions that keep it, such as
//!   `channel::receive_now` or `io::write_stdout` (D-2076, D-2081,
//!   D-2083), are callees like any other (D-2099); one that is itself an
//!   `@external` wrapper, such as `io::println`, stays a call by the
//!   wrapper rule. A direct call of a
//!   std kernel moves its counted arguments into temporaries first, so a
//!   function that makes one is a callee like any other: the counting and
//!   the unwind pass, which run after inlining, give the merged function
//!   the counts and the edge the call needs (D-698).
//! - Its cost is its statements plus its blocks, after its own inlining
//!   and clean-up. A call is inlined when the callee costs at most
//!   [`InlineBudget::inline`], within a growth of the unit of
//!   [`InlineBudget::unit_growth_percent`]; a callee of at most
//!   [`InlineBudget::always`] is exempt from that growth. No function grows
//!   past [`InlineBudget::function`], D-780's bound for the register
//!   allocator.
//! - The functions are visited by the strongly connected components of the
//!   call graph, callees first, and each one's calls in block and statement
//!   order, greedily in one pass. A copied body of the unit is never
//!   searched again, so bodies are inlined flat. A body of another unit is
//!   searched once more for calls of other units' functions only, which
//!   its own unit may have left for its budgets, and what that copies is
//!   searched no more. Every order comes from the unit's own order, so the
//!   result does not depend on threads (D-264).
//! - [`optimize_across`] also takes the functions of other units whose
//!   exports [`Bodies`] gives, chosen with the same budgets; each such
//!   function is a leaf of the unit's call graph. A shared function (a
//!   value shim, a tuple function, a `dyn` forwarder) is never inlined
//!   into: every unit that needs one defines its own copy, and every copy
//!   of a symbol must be the same (D-918).
//! - A closure's code is a callee too where a call names it by key, which
//!   the clean-up writes for a call of a closure it knows (design T11),
//!   unless it calls its own `self`. A host whose indirect calls the
//!   clean-up may settle is cleaned up before its calls are searched, and
//!   when the clean-up after inlining settles more of them, its calls are
//!   searched once more.
//! - Every function is then cleaned up ([`crate::simplify`]).
//! - With the `spec` lever each host's calls then get their clones
//!   ([`crate::specialize`]), and the clones, in creation order, are
//!   inlined into and cleaned up as hosts are, and get clones of their own
//!   to the depth allowed. The inliner copies a host's body as it was
//!   before its calls got clones, and so does an export.

use std::sync::Arc;

use cheby_iface::{DefId, Ice, Idx, PackageId};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::defs::Defs;
use crate::export::Exported;
use crate::ir::{
    Abi, Block, BlockId, Callee, Const, FnKey, Function, Local, LocalDecl, MirModule, Operand,
    Rvalue, StaticId, StaticObject, Stmt, StrId, Terminator, UnitKind,
};
use crate::positions::{InlineScope, Pos, PosRef, ScopeRef};
use crate::repr::Repr;

/// Where a call to inline sits in its block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SiteAt {
    /// Statement `n` of the block, `dst = call f(args)`.
    Stmt(usize),
    /// The block's terminator, `tail_call f(args)`.
    Tail,
}

/// A direct call to inline: its block and its place there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CallSite {
    pub block: BlockId,
    pub at: SiteAt,
}

/// Where the statements of a copied body take their source positions
/// from (D-938).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CopiedPositions {
    /// Their own, joined to the caller's table: the body is in the caller's
    /// file.
    Own,
    /// The inlined call's: the body is in another file, and a line table
    /// names one file (D-1172).
    AtCall,
}

/// What a splice added to the caller.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Spliced {
    /// The continuation block, which holds the rest of the call's block;
    /// `None` at a tail call.
    pub cont: Option<BlockId>,
    /// The copied body's blocks, in the callee's order: the first one is
    /// the callee's entry.
    pub body: Vec<BlockId>,
}

/// The size of `f`: its statements and its blocks, the unit of
/// `FunctionBuilder::size` and of D-780's bound.
#[must_use]
pub fn cost(f: &Function) -> usize {
    f.blocks
        .iter()
        .map(|b| b.stmts.len())
        .fold(f.blocks.len(), usize::saturating_add)
}

/// Which call location the calls copied from a body take (module docs).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CopiedLocs {
    /// Their own, and the inlined call's for a call that has none: a body
    /// copied into a host on its own side of package `std` (D-856).
    Own,
    /// The inlined call's, for every one: a body of `std` copied into a
    /// host outside it, so that a report names the user's call as it does
    /// when the frame is kept (D-2099).
    AtCall,
}

/// The frame of an inlined call that a backtrace shows (D-2606): what the
/// splice records as the copied body's inline scope (D-2607,
/// [`InlineScope`]), beside what it knows of the call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Frame {
    /// The callee's display name (D-1041).
    pub name: Box<str>,
    /// Whether the callee's own calls are located (D-856, D-870).
    pub located: bool,
}

/// Copies `callee`'s body into `host` at the direct call `site`, as the
/// module docs say, each copied call keeping its own location
/// ([`CopiedLocs::Own`]) and the body recording no frame of its own;
/// [`splice_with`] chooses.
///
/// # Errors
///
/// As [`splice_with`].
pub fn splice(
    host: &mut Function,
    site: CallSite,
    callee: &Function,
    positions: CopiedPositions,
) -> Result<Spliced, Ice> {
    splice_with(host, site, callee, positions, CopiedLocs::Own, None)
}

/// Copies `callee`'s body into `host` at the direct call `site`, as the
/// module docs say, the copied calls taking their locations as `locs`
/// says. With `frame`, the copied code is an inline scope of its own
/// (D-2607), inside the scope of the call; without, it joins the call's
/// scope. The body's own scopes come with it either way. `callee` must
/// name the defs, statics and functions of `host`'s unit. It is lowered
/// MIR without counts or unwind edges, of the Cheby convention, and takes
/// as many parameters as the call passes.
///
/// # Errors
///
/// An [`Ice`] if `site` is no direct call, or if either function is not
/// lowered MIR of that shape.
#[expect(
    clippy::too_many_lines,
    reason = "the steps of the module docs' splice, in their order"
)]
pub fn splice_with(
    host: &mut Function,
    site: CallSite,
    callee: &Function,
    positions: CopiedPositions,
    locs: CopiedLocs,
    frame: Option<&Frame>,
) -> Result<Spliced, Ice> {
    check_body(callee)?;
    if host.abi != Abi::Cheby || host.precounted {
        return Err(Ice::new(
            "inline: only a counted Cheby function is inlined into",
        ));
    }
    let block = host.block(site.block)?;
    if !block.unwind.is_empty() {
        return Err(Ice::new("inline: the call's block has unwind edges"));
    }
    let (dst, args, call_pos) = match site.at {
        SiteAt::Stmt(i) => match block.stmts.get(i) {
            Some(Stmt::Assign {
                dst,
                value:
                    Rvalue::Call {
                        callee: Callee::Direct(_) | Callee::Code(_),
                        args,
                    },
            }) => (Some(*dst), args.clone(), block.pos_at(i)),
            _ => return Err(Ice::new("inline: the site is no direct call")),
        },
        SiteAt::Tail => {
            let Terminator::TailCall {
                callee: Callee::Direct(_) | Callee::Code(_),
                args,
            } = &block.term
            else {
                return Err(Ice::new("inline: the site is no direct tail call"));
            };
            (None, args.clone(), block.term_pos())
        }
    };
    if args.len() != callee.params.len() {
        return Err(Ice::new(format!(
            "inline: a call with {} arguments of a function of {}",
            args.len(),
            callee.params.len()
        )));
    }
    let host_has_pos = block.has_positions();
    let first = host.blocks.len();
    let base = if dst.is_some() {
        first
            .checked_add(1)
            .ok_or_else(|| Ice::new("inline: too many blocks"))?
    } else {
        first
    };
    let host_loc = dst.and_then(|d| call_loc(host, d));
    let scopes = ScopeMap::new(host, callee, call_pos, host_loc, site.at, frame)?;
    let mut cx = Copier::new(
        host,
        callee,
        &args,
        base,
        (positions, call_pos, host_has_pos),
        scopes,
    )?;
    let mut blocks = Vec::with_capacity(callee.blocks.len());
    let mut copied_locs: Vec<(Local, StrId)> = Vec::new();
    for b in &callee.blocks {
        blocks.push(cx.block(
            host,
            b,
            dst.is_some().then_some(first),
            host_loc,
            locs,
            &mut copied_locs,
        )?);
    }
    let materialized = std::mem::take(&mut cx.materialized_stmts);
    let entry = block_id(base)?;
    // The call's block: its statements up to the call, the constants'
    // locals, and a jump into the body.
    let b = host
        .blocks
        .get_mut(site.block)
        .ok_or_else(|| Ice::new("inline: the call's block"))?;
    let mut cont = None;
    match site.at {
        SiteAt::Stmt(i) => {
            let after = i
                .checked_add(1)
                .ok_or_else(|| Ice::new("inline: statement index"))?;
            let rest = b.stmts.split_off(after);
            b.stmts.pop();
            let rest_pos = if host_has_pos {
                let rest_pos = b.pos.split_off(after);
                b.pos.truncate(i);
                rest_pos
            } else {
                Vec::new()
            };
            let term = std::mem::replace(
                &mut b.term,
                Terminator::Goto {
                    target: entry,
                    args: Vec::new(),
                },
            );
            push_materialized(b, materialized, call_pos, host_has_pos);
            if host_has_pos {
                b.pos.push(call_pos);
            }
            let params = dst.into_iter().collect();
            cont = Some(Block {
                params,
                stmts: rest,
                term,
                unwind: Vec::new(),
                pos: rest_pos,
            });
        }
        SiteAt::Tail => {
            let term_pos = b.term_pos();
            if host_has_pos {
                b.pos.pop();
            }
            push_materialized(b, materialized, call_pos, host_has_pos);
            if host_has_pos {
                b.pos.push(term_pos);
            }
            b.term = Terminator::Goto {
                target: entry,
                args: Vec::new(),
            };
        }
    }
    let mut out = Spliced {
        cont: None,
        body: Vec::with_capacity(blocks.len()),
    };
    if let Some(c) = cont {
        out.cont = Some(host.blocks.push(c)?);
    }
    for b in blocks {
        out.body.push(host.blocks.push(b)?);
    }
    if let Some(d) = dst {
        host.call_locs.retain(|&(l, _)| l != d);
        host.sites.retain(|&(l, _)| l != d);
    }
    host.call_locs.extend(copied_locs);
    host.call_locs.sort_by_key(|&(l, _)| l);
    Ok(out)
}

/// The constants' locals of a splice, appended to the call's block before
/// its terminator, at the call's position.
fn push_materialized(b: &mut Block, stmts: Vec<Stmt>, at: PosRef, has_pos: bool) {
    for stmt in stmts {
        b.stmts.push(stmt);
        if has_pos {
            b.pos.push(at);
        }
    }
}

/// The location recorded for the call that defines `local`.
fn call_loc(f: &Function, local: Local) -> Option<StrId> {
    f.call_locs
        .binary_search_by_key(&local, |&(l, _)| l)
        .ok()
        .and_then(|at| f.call_locs.get(at))
        .map(|&(_, loc)| loc)
}

fn block_id(n: usize) -> Result<BlockId, Ice> {
    BlockId::from_usize(n).ok_or_else(|| Ice::new("inline: too many blocks"))
}

/// Checks that `f` is a body the splice can copy: lowered MIR of the
/// Cheby convention with a uniform result, no counts and no unwinding.
fn check_body(f: &Function) -> Result<(), Ice> {
    if f.abi != Abi::Cheby || f.ret != Repr::Value || f.precounted || f.entry_unwind.is_some() {
        return Err(Ice::new(format!(
            "inline: {:?} is not a lowered Cheby body",
            f.key
        )));
    }
    for b in &f.blocks {
        if !b.unwind.is_empty() || matches!(b.term, Terminator::Resume) {
            return Err(Ice::new(format!("inline: {:?} unwinds", f.key)));
        }
        for s in &b.stmts {
            let lowered = match s {
                Stmt::Assign { value, .. } | Stmt::Eval(value) => {
                    !matches!(value, Rvalue::DropReuse { .. } | Rvalue::AllocReuse { .. })
                }
                Stmt::Dup(_) | Stmt::Drop(_) | Stmt::DropKeep { .. } | Stmt::ClearUnwind => false,
            };
            if !lowered {
                return Err(Ice::new(format!("inline: {:?} is counted", f.key)));
            }
        }
    }
    Ok(())
}

/// The locals `f` uses where only a local may stand: a field read's or
/// layout read's base, a tuple being filled, an indirect callee, and what
/// counts and reuse name.
pub(crate) fn local_only_uses(f: &Function) -> FxHashSet<Local> {
    let mut out = FxHashSet::default();
    for b in &f.blocks {
        for s in &b.stmts {
            match s {
                Stmt::Assign { value, .. } | Stmt::Eval(value) => {
                    rvalue_local_only(value, &mut out);
                }
                Stmt::Dup(l) | Stmt::Drop(l) => {
                    out.insert(*l);
                }
                Stmt::DropKeep { local, keep, .. } => {
                    out.insert(*local);
                    out.extend(keep.iter().map(|&(_, p)| p));
                }
                Stmt::ClearUnwind => {}
            }
        }
        if let Terminator::TailCall {
            callee: Callee::Indirect(l),
            ..
        } = &b.term
        {
            out.insert(*l);
        }
    }
    out
}

/// The locals `value` uses where only a local may stand.
fn rvalue_local_only(value: &Rvalue, out: &mut FxHashSet<Local>) {
    match value {
        Rvalue::Field { base, .. }
        | Rvalue::ReadLayout { base }
        | Rvalue::HoleAddr { base, .. } => {
            out.insert(*base);
        }
        Rvalue::InitField { obj, .. } => {
            out.insert(*obj);
        }
        Rvalue::DropReuse { local, keep, .. } => {
            out.insert(*local);
            out.extend(keep.iter().map(|&(_, p)| p));
        }
        Rvalue::AllocReuse { token, .. } => {
            out.insert(*token);
        }
        Rvalue::Call {
            callee: Callee::Indirect(l),
            ..
        } => {
            out.insert(*l);
        }
        Rvalue::Use(_)
        | Rvalue::Call { .. }
        | Rvalue::CallForeign { .. }
        | Rvalue::CallJs { .. }
        | Rvalue::CallRuntime { .. }
        | Rvalue::Alloc { .. }
        | Rvalue::AllocPlaceholder { .. }
        | Rvalue::StoreHole { .. }
        | Rvalue::LoadConst(_)
        | Rvalue::Box { .. }
        | Rvalue::Unbox { .. }
        | Rvalue::Checked { .. }
        | Rvalue::Compare { .. }
        | Rvalue::FloatArith { .. }
        | Rvalue::Bitwise { .. }
        | Rvalue::FloatNeg { .. }
        | Rvalue::Convert { .. }
        | Rvalue::FloatSqrt { .. }
        | Rvalue::Wrapping { .. }
        | Rvalue::Not(_)
        | Rvalue::ReadTag { .. } => {}
    }
}

/// The renaming of one splice: the callee's locals, strings, blocks and
/// positions in the host.
struct Copier<'c> {
    callee: &'c Function,
    /// Each callee local's operand in the host, by index: the argument for
    /// a parameter, a new local otherwise.
    operands: Vec<Option<Operand>>,
    /// The local of a parameter whose argument is a constant, where only a
    /// local may stand, by index.
    materialized: Vec<Option<Local>>,
    /// The statements that define those locals, and the moves of the
    /// counted arguments the body never uses, for the call's block.
    materialized_stmts: Vec<Stmt>,
    /// Each callee string's id in the host's table, by index; none for a
    /// string the body does not use, such as its entry's location.
    strings: Vec<Option<StrId>>,
    /// Each callee call location's id in the host's table, by index.
    loc_strings: Vec<Option<StrId>>,
    /// The host block of the callee's first block.
    base: usize,
    positions: CopiedPositions,
    /// The host's positions with their scopes, for interning.
    pos_ids: FxHashMap<(Pos, ScopeRef), PosRef>,
    call_pos: PosRef,
    /// Whether the call's block keeps positions.
    host_has_pos: bool,
    /// Where the callee's inline scopes go in the host (D-2607).
    scopes: ScopeMap,
}

/// Where a splice puts the callee's inline scopes in the host (D-2607):
/// the callee's own code goes to `own`, a scope of its own (the call's
/// frame) or the call's scope, and its scope `n` to the host's scope
/// `base + n`.
#[derive(Clone, Copy, Debug)]
struct ScopeMap {
    /// The scope of the call in the host: what a tail call of the body,
    /// which the splice makes a call, belongs to, since that call
    /// replaced the callee's frame (D-015).
    parent: ScopeRef,
    own: ScopeRef,
    base: u32,
    /// Whether any copied code is in a scope other than the host's own
    /// code: the copied blocks then keep positions, which carry the
    /// scopes.
    any: bool,
}

impl ScopeMap {
    /// Appends to `host` the scope of the call (with `frame`) and the
    /// callee's scopes, each with its parent in the host.
    fn new(
        host: &mut Function,
        callee: &Function,
        call_pos: PosRef,
        host_loc: Option<StrId>,
        at: SiteAt,
        frame: Option<&Frame>,
    ) -> Result<Self, Ice> {
        let parent = host.positions.scope(call_pos);
        let own = match frame {
            Some(frame) => {
                let call = host_loc
                    .and_then(|loc| host.call_loc_strings.get(loc))
                    .cloned();
                host.positions.push_scope(InlineScope {
                    parent,
                    name: frame.name.clone(),
                    call,
                    tail: at == SiteAt::Tail,
                    located: frame.located,
                })?
            }
            None => parent,
        };
        let base = u32::try_from(host.positions.scopes.len())
            .map_err(|_| Ice::new("too many inline scopes in one function"))?;
        for scope in &callee.positions.scopes {
            let mut copy = scope.clone();
            copy.parent = match scope.parent.bits() {
                0 => own,
                n => ScopeRef::from_bits(
                    base.checked_add(n)
                        .ok_or_else(|| Ice::new("too many inline scopes in one function"))?,
                ),
            };
            host.positions.push_scope(copy)?;
        }
        Ok(Self {
            parent,
            own,
            base,
            any: !own.is_own() || !callee.positions.scopes.is_empty(),
        })
    }

    /// The host scope of the callee's scope `s`.
    fn map(&self, s: ScopeRef) -> Result<ScopeRef, Ice> {
        match s.bits() {
            0 => Ok(self.own),
            n => self
                .base
                .checked_add(n)
                .map(ScopeRef::from_bits)
                .ok_or_else(|| Ice::new("too many inline scopes in one function")),
        }
    }
}

impl<'c> Copier<'c> {
    fn new(
        host: &mut Function,
        callee: &'c Function,
        args: &[Operand],
        base: usize,
        (positions, call_pos, host_has_pos): (CopiedPositions, PosRef, bool),
        scopes: ScopeMap,
    ) -> Result<Self, Ice> {
        let n = callee.locals.len();
        let mut operands: Vec<Option<Operand>> = vec![None; n];
        let mut materialized: Vec<Option<Local>> = vec![None; n];
        let mut materialized_stmts = Vec::new();
        let local_only = local_only_uses(callee);
        let uses = crate::simplify::use_counts(callee);
        for (&p, arg) in callee.params.iter().zip(args) {
            let slot = operands
                .get_mut(p.index())
                .ok_or_else(|| Ice::new("inline: a parameter outside the locals"))?;
            *slot = Some(arg.clone());
            // A counted argument the body never uses was released at the
            // callee's entry: a move at the call keeps that release there,
            // so a handle's drop function runs where it did (D-205).
            if let Operand::Local(x) = arg
                && host.local(*x)?.repr == Repr::Value
                && uses.get(p.index()).is_none_or(|&n| n == 0)
            {
                let keep = host.locals.push(LocalDecl {
                    repr: Repr::Value,
                    name: None,
                    ty: None,
                })?;
                materialized_stmts.push(Stmt::Assign {
                    dst: keep,
                    value: Rvalue::Use(arg.clone()),
                });
            }
            if let Operand::Const(c) = arg
                && local_only.contains(&p)
            {
                let decl = callee.local(p)?.clone();
                let m = host.locals.push(decl)?;
                materialized_stmts.push(Stmt::Assign {
                    dst: m,
                    value: Rvalue::Use(Operand::Const(c.clone())),
                });
                if let Some(slot) = materialized.get_mut(p.index()) {
                    *slot = Some(m);
                }
            }
        }
        for (l, decl) in callee.locals.iter_enumerated() {
            let Some(slot) = operands.get_mut(l.index()) else {
                continue;
            };
            if slot.is_none() && !callee.params.contains(&l) {
                *slot = Some(Operand::Local(host.locals.push(decl.clone())?));
            }
        }
        let strings = intern_used(&mut host.strings, &callee.strings, &used_strings(callee))?;
        let every = vec![true; callee.call_loc_strings.len()];
        let loc_strings =
            intern_used(&mut host.call_loc_strings, &callee.call_loc_strings, &every)?;
        let pos_ids = (1..=host.positions.table.len())
            .filter_map(|bits| {
                let r = PosRef::from_bits(u32::try_from(bits).ok()?);
                Some((host.positions.entry_at(r)?, r))
            })
            .collect();
        Ok(Self {
            callee,
            operands,
            materialized,
            materialized_stmts,
            strings,
            loc_strings,
            base,
            positions,
            pos_ids,
            call_pos,
            host_has_pos,
            scopes,
        })
    }

    /// The host block of callee block `b`.
    fn target(&self, b: BlockId) -> Result<BlockId, Ice> {
        block_id(
            self.base
                .checked_add(b.index())
                .ok_or_else(|| Ice::new("inline: too many blocks"))?,
        )
    }

    fn operand(&self, op: &Operand) -> Result<Operand, Ice> {
        match op {
            Operand::Local(l) => self
                .operands
                .get(l.index())
                .cloned()
                .flatten()
                .ok_or_else(|| Ice::new(format!("inline: unknown local _{}", l.as_u32()))),
            Operand::Const(c) => Ok(Operand::Const(self.constant(c)?)),
        }
    }

    fn operands(&self, ops: &[Operand]) -> Result<Vec<Operand>, Ice> {
        ops.iter().map(|op| self.operand(op)).collect()
    }

    fn constant(&self, c: &Const) -> Result<Const, Ice> {
        Ok(match c {
            Const::Str(id) => Const::Str(self.string(*id)?),
            Const::Int(_)
            | Const::Float(_)
            | Const::Bool(_)
            | Const::Sized { .. }
            | Const::Nil
            | Const::StaticCtor(_)
            | Const::FnValue(_)
            | Const::Code(_)
            | Const::EmptyList
            | Const::Static(_)
            | Const::BuiltinDesc(_)
            | Const::Ctx
            | Const::ErrNil => c.clone(),
        })
    }

    fn string(&self, id: StrId) -> Result<StrId, Ice> {
        self.strings
            .get(id.index())
            .copied()
            .flatten()
            .ok_or_else(|| Ice::new(format!("inline: unknown string str#{}", id.as_u32())))
    }

    /// The host local of callee local `l` where only a local may stand.
    fn local(&self, l: Local) -> Result<Local, Ice> {
        if let Some(&Some(m)) = self.materialized.get(l.index()) {
            return Ok(m);
        }
        match self.operands.get(l.index()) {
            Some(Some(Operand::Local(x))) => Ok(*x),
            Some(Some(Operand::Const(_))) => Err(Ice::new(
                "inline: a constant argument where only a local may stand",
            )),
            Some(None) | None => Err(Ice::new(format!("inline: unknown local _{}", l.as_u32()))),
        }
    }

    fn callee_of(&self, callee: &Callee) -> Result<Callee, Ice> {
        Ok(match callee {
            Callee::Indirect(l) => Callee::Indirect(self.local(*l)?),
            Callee::Direct(_) | Callee::Borrowing(..) | Callee::Code(_) => callee.clone(),
        })
    }

    fn keep(&self, keep: &[(u32, Local)]) -> Result<Vec<(u32, Local)>, Ice> {
        keep.iter().map(|&(i, p)| Ok((i, self.local(p)?))).collect()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "its match names every variant (D-1560)"
    )]
    fn rvalue(&self, value: &Rvalue) -> Result<Rvalue, Ice> {
        Ok(match value {
            Rvalue::Use(op) => Rvalue::Use(self.operand(op)?),
            Rvalue::Call { callee, args } => Rvalue::Call {
                callee: self.callee_of(callee)?,
                args: self.operands(args)?,
            },
            Rvalue::CallForeign {
                symbol,
                sig,
                args,
                blocking,
            } => Rvalue::CallForeign {
                symbol: symbol.clone(),
                sig: sig.clone(),
                args: self.operands(args)?,
                blocking: *blocking,
            },
            Rvalue::CallJs { callee, args } => {
                let mut callee = callee.clone();
                callee.loc = callee.loc.map(|loc| self.string(loc)).transpose()?;
                Rvalue::CallJs {
                    callee,
                    args: self.operands(args)?,
                }
            }
            Rvalue::CallRuntime { func, args } => Rvalue::CallRuntime {
                func: *func,
                args: self.operands(args)?,
            },
            Rvalue::Alloc { layout, fields } => Rvalue::Alloc {
                layout: *layout,
                fields: self.operands(fields)?,
            },
            Rvalue::AllocPlaceholder { layout } => Rvalue::AllocPlaceholder { layout: *layout },
            Rvalue::InitField {
                obj,
                layout,
                field,
                value,
            } => Rvalue::InitField {
                obj: self.local(*obj)?,
                layout: *layout,
                field: *field,
                value: self.operand(value)?,
            },
            Rvalue::HoleAddr {
                base,
                layout,
                field,
            } => Rvalue::HoleAddr {
                base: self.local(*base)?,
                layout: *layout,
                field: *field,
            },
            Rvalue::StoreHole { hole, value } => Rvalue::StoreHole {
                hole: self.operand(hole)?,
                value: self.operand(value)?,
            },
            Rvalue::Field {
                base,
                layout,
                field,
            } => Rvalue::Field {
                base: self.local(*base)?,
                layout: *layout,
                field: *field,
            },
            Rvalue::ReadLayout { base } => Rvalue::ReadLayout {
                base: self.local(*base)?,
            },
            Rvalue::LoadConst(def) => Rvalue::LoadConst(*def),
            Rvalue::Box { value, from } => Rvalue::Box {
                value: self.operand(value)?,
                from: *from,
            },
            Rvalue::Unbox { value, to } => Rvalue::Unbox {
                value: self.operand(value)?,
                to: *to,
            },
            Rvalue::Checked {
                op,
                lhs,
                rhs,
                repr,
                loc,
            } => Rvalue::Checked {
                op: *op,
                lhs: self.operand(lhs)?,
                rhs: self.operand(rhs)?,
                repr: *repr,
                loc: self.string(*loc)?,
            },
            Rvalue::Compare { op, lhs, rhs, repr } => Rvalue::Compare {
                op: *op,
                lhs: self.operand(lhs)?,
                rhs: self.operand(rhs)?,
                repr: *repr,
            },
            Rvalue::FloatArith { op, lhs, rhs, repr } => Rvalue::FloatArith {
                op: *op,
                lhs: self.operand(lhs)?,
                rhs: self.operand(rhs)?,
                repr: *repr,
            },
            Rvalue::Bitwise { op, lhs, rhs, repr } => Rvalue::Bitwise {
                op: *op,
                lhs: self.operand(lhs)?,
                rhs: self.operand(rhs)?,
                repr: *repr,
            },
            Rvalue::FloatNeg { value, repr } => Rvalue::FloatNeg {
                value: self.operand(value)?,
                repr: *repr,
            },
            Rvalue::Convert { value, from, to } => Rvalue::Convert {
                value: self.operand(value)?,
                from: *from,
                to: *to,
            },
            Rvalue::FloatSqrt { value, repr } => Rvalue::FloatSqrt {
                value: self.operand(value)?,
                repr: *repr,
            },
            Rvalue::Wrapping { op, lhs, rhs, repr } => Rvalue::Wrapping {
                op: *op,
                lhs: self.operand(lhs)?,
                rhs: self.operand(rhs)?,
                repr: *repr,
            },
            Rvalue::Not(op) => Rvalue::Not(self.operand(op)?),
            Rvalue::ReadTag { base, ty } => Rvalue::ReadTag {
                base: self.operand(base)?,
                ty: *ty,
            },
            Rvalue::DropReuse {
                local,
                layout,
                keep,
            } => Rvalue::DropReuse {
                local: self.local(*local)?,
                layout: *layout,
                keep: self.keep(keep)?,
            },
            Rvalue::AllocReuse {
                token,
                layout,
                fields,
            } => Rvalue::AllocReuse {
                token: self.local(*token)?,
                layout: *layout,
                fields: self.operands(fields)?,
            },
        })
    }

    fn stmt(&self, s: &Stmt) -> Result<Stmt, Ice> {
        Ok(match s {
            Stmt::Assign { dst, value } => Stmt::Assign {
                dst: self.local(*dst)?,
                value: self.rvalue(value)?,
            },
            Stmt::Eval(value) => Stmt::Eval(self.rvalue(value)?),
            Stmt::Dup(l) => Stmt::Dup(self.local(*l)?),
            Stmt::Drop(l) => Stmt::Drop(self.local(*l)?),
            Stmt::DropKeep {
                local,
                layout,
                keep,
            } => Stmt::DropKeep {
                local: self.local(*local)?,
                layout: *layout,
                keep: self.keep(keep)?,
            },
            Stmt::ClearUnwind => Stmt::ClearUnwind,
        })
    }

    /// The host's entry for the position `pos` in `scope`, added on first
    /// use; none for no position in the host's own code.
    fn intern(&mut self, host: &mut Function, pos: Pos, scope: ScopeRef) -> Result<PosRef, Ice> {
        if pos == Pos::NO_LINE && scope.is_own() {
            return Ok(PosRef::NONE);
        }
        if let Some(&id) = self.pos_ids.get(&(pos, scope)) {
            return Ok(id);
        }
        let id = host.positions.push(pos, scope)?;
        self.pos_ids.insert((pos, scope), id);
        Ok(id)
    }

    /// The host position of callee position `r`, in the scope its code
    /// goes to (D-2607): its own line, or the call's line when the body
    /// is from another file (D-1172).
    fn pos(&mut self, host: &mut Function, r: PosRef) -> Result<PosRef, Ice> {
        let (own, scope) = self
            .callee
            .positions
            .entry_at(r)
            .unwrap_or((Pos::NO_LINE, ScopeRef::OWN));
        let scope = self.scopes.map(scope)?;
        let pos = match self.positions {
            CopiedPositions::Own => own,
            CopiedPositions::AtCall => {
                if self.call_pos.is_none() && scope.is_own() {
                    return Ok(PosRef::NONE);
                }
                host.positions
                    .entry_at(self.call_pos)
                    .map_or(Pos::NO_LINE, |(pos, _)| pos)
            }
        };
        self.intern(host, pos, scope)
    }

    /// The positions of a copied block: the callee block's own, or the
    /// call's for each statement and the terminator when the call's block
    /// keeps positions, each in its scope; with no position of the callee
    /// block's, its code's scope (D-2607). None when nothing would carry a
    /// line or a scope.
    fn block_pos(&mut self, host: &mut Function, b: &Block) -> Result<Vec<PosRef>, Ice> {
        let n = b.stmts.len().saturating_add(1);
        match self.positions {
            CopiedPositions::Own if b.has_positions() => {
                b.pos.iter().map(|&r| self.pos(host, r)).collect()
            }
            CopiedPositions::AtCall if self.host_has_pos || self.scopes.any => {
                if b.has_positions() {
                    b.pos.iter().map(|&r| self.pos(host, r)).collect()
                } else {
                    let r = self.pos(host, PosRef::NONE)?;
                    Ok(vec![r; n])
                }
            }
            CopiedPositions::Own if self.scopes.any => {
                let r = self.pos(host, PosRef::NONE)?;
                Ok(vec![r; n])
            }
            CopiedPositions::Own | CopiedPositions::AtCall => Ok(Vec::new()),
        }
    }

    /// The position of a callee tail call that the splice makes a call,
    /// at the terminator's position `term`: the same line, in the scope of
    /// the inlined call, since the tail call replaced the callee's frame
    /// (D-015, D-2606).
    fn tail_call_pos(&mut self, host: &mut Function, term: PosRef) -> Result<PosRef, Ice> {
        let (pos, _) = host
            .positions
            .entry_at(term)
            .unwrap_or((Pos::NO_LINE, ScopeRef::OWN));
        self.intern(host, pos, self.scopes.parent)
    }

    /// The copy of callee block `b`. With `cont` (a call in a statement),
    /// returns jump there and tail calls become calls that jump there, each
    /// such call taking `host_loc` as its location; every other copied call
    /// takes its own location or `host_loc` as `which` says, and the call
    /// locations of the copied calls are added to `locs`.
    fn block(
        &mut self,
        host: &mut Function,
        b: &Block,
        cont: Option<usize>,
        host_loc: Option<StrId>,
        which: CopiedLocs,
        locs: &mut Vec<(Local, StrId)>,
    ) -> Result<Block, Ice> {
        let params = b
            .params
            .iter()
            .map(|&p| self.local(p))
            .collect::<Result<Vec<_>, Ice>>()?;
        let mut stmts = Vec::with_capacity(b.stmts.len().saturating_add(1));
        for s in &b.stmts {
            let copied = self.stmt(s)?;
            if let (
                Stmt::Assign {
                    dst,
                    value: Rvalue::Call { .. } | Rvalue::CallJs { .. },
                },
                Stmt::Assign { dst: new, .. },
            ) = (s, &copied)
            {
                let own = call_loc(self.callee, *dst)
                    .and_then(|loc| self.loc_strings.get(loc.index()).copied().flatten());
                let loc = match which {
                    CopiedLocs::Own => own.or(host_loc),
                    CopiedLocs::AtCall => host_loc.or(own),
                };
                if let Some(loc) = loc {
                    locs.push((*new, loc));
                }
            }
            stmts.push(copied);
        }
        let mut pos = self.block_pos(host, b)?;
        let cont = cont.map(block_id).transpose()?;
        let term = match (&b.term, cont) {
            (Terminator::Return(op), Some(cont)) => Terminator::Goto {
                target: cont,
                args: vec![self.operand(op)?],
            },
            (Terminator::TailCall { callee, args }, Some(cont)) => {
                let result = host.locals.push(LocalDecl {
                    repr: Repr::Value,
                    name: None,
                    ty: None,
                })?;
                stmts.push(Stmt::Assign {
                    dst: result,
                    value: Rvalue::Call {
                        callee: self.callee_of(callee)?,
                        args: self.operands(args)?,
                    },
                });
                if let Some(&term_pos) = pos.last() {
                    let call_pos = self.tail_call_pos(host, term_pos)?;
                    let at = pos.len().saturating_sub(1);
                    pos.insert(at, call_pos);
                }
                if let Some(loc) = host_loc {
                    locs.push((result, loc));
                }
                Terminator::Goto {
                    target: cont,
                    args: vec![Operand::Local(result)],
                }
            }
            (Terminator::Return(op), None) => Terminator::Return(self.operand(op)?),
            (Terminator::TailCall { callee, args }, None) => Terminator::TailCall {
                callee: self.callee_of(callee)?,
                args: self.operands(args)?,
            },
            (Terminator::Goto { target, args }, _) => Terminator::Goto {
                target: self.target(*target)?,
                args: self.operands(args)?,
            },
            (Terminator::Branch { cond, then_, else_ }, _) => Terminator::Branch {
                cond: self.operand(cond)?,
                then_: self.target(*then_)?,
                else_: self.target(*else_)?,
            },
            (Terminator::Switch { on, cases, default }, _) => Terminator::Switch {
                on: self.operand(on)?,
                cases: cases
                    .iter()
                    .map(|&(v, t)| Ok((v, self.target(t)?)))
                    .collect::<Result<Vec<_>, Ice>>()?,
                default: default.map(|t| self.target(t)).transpose()?,
            },
            (Terminator::Panic { kind, message, loc }, _) => Terminator::Panic {
                kind: *kind,
                message: message.as_ref().map(|m| self.operand(m)).transpose()?,
                loc: self.string(*loc)?,
            },
            (Terminator::Unreachable, _) => Terminator::Unreachable,
            (Terminator::Resume, _) => return Err(Ice::new("inline: a body that resumes")),
        };
        Ok(Block {
            params,
            stmts,
            term,
            unwind: Vec::new(),
            pos,
        })
    }
}

/// Which strings of `f`'s table its body uses: constants, checked
/// operations', JS calls' and panics' locations. Not its entry's location, which an
/// inlined body has no use for.
fn used_strings(f: &Function) -> Vec<bool> {
    let mut ids: Vec<StrId> = Vec::new();
    let operand = |ids: &mut Vec<StrId>, op: &Operand| {
        if let Operand::Const(Const::Str(id)) = op {
            ids.push(*id);
        }
    };
    for b in &f.blocks {
        for s in &b.stmts {
            if let Stmt::Assign { value, .. } | Stmt::Eval(value) = s {
                for op in value.operands() {
                    operand(&mut ids, &op);
                }
                if let Rvalue::Checked { loc, .. } = value {
                    ids.push(*loc);
                }
                if let Rvalue::CallJs { callee, .. } = value {
                    ids.extend(callee.loc);
                }
            }
        }
        match &b.term {
            Terminator::Return(op)
            | Terminator::Branch { cond: op, .. }
            | Terminator::Switch { on: op, .. } => operand(&mut ids, op),
            Terminator::TailCall { args, .. } | Terminator::Goto { args, .. } => {
                for op in args {
                    operand(&mut ids, op);
                }
            }
            Terminator::Panic { message, loc, .. } => {
                if let Some(m) = message {
                    operand(&mut ids, m);
                }
                ids.push(*loc);
            }
            Terminator::Unreachable | Terminator::Resume => {}
        }
    }
    let mut used = vec![false; f.strings.len()];
    for id in ids {
        if let Some(u) = used.get_mut(id.index()) {
            *u = true;
        }
    }
    used
}

/// The id in `table` of each string of `from` that `used` marks, in
/// order, added to `table` when it holds no equal string; none for the
/// others.
fn intern_used(
    table: &mut cheby_iface::IndexVec<StrId, Box<str>>,
    from: &cheby_iface::IndexVec<StrId, Box<str>>,
    used: &[bool],
) -> Result<Vec<Option<StrId>>, Ice> {
    if from.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids: FxHashMap<Box<str>, StrId> = table
        .iter_enumerated()
        .map(|(id, s)| (s.clone(), id))
        .collect();
    let mut out = Vec::with_capacity(from.len());
    for (n, s) in from.iter().enumerate() {
        if used.get(n) != Some(&true) {
            out.push(None);
            continue;
        }
        let id = if let Some(&id) = ids.get(s) {
            id
        } else {
            let id = table.push(s.clone())?;
            ids.insert(s.clone(), id);
            id
        };
        out.push(Some(id));
    }
    Ok(out)
}

/// Which release passes run beside inlining and its clean-up: the
/// release profile's `spec` and `unbox` levers ([`crate::ReleaseOptions`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "two levers of the profile and two facts of the target, each read alone"
)]
pub struct Passes {
    /// Calls of known dictionaries, function values and closures made
    /// direct by the clean-up ([`crate::simplify`]), and clones for the
    /// calls that pass them ([`crate::specialize`]).
    pub spec: bool,
    /// Unboxed parameters and results of clones ([`crate::unbox`]), with
    /// `spec`.
    pub unbox: bool,
    /// Whether a closure's code is written inside the function that makes
    /// the closure, as on `js`, so that nothing else reads its captures.
    pub nested_closures: bool,
    /// Whether an `Int` holds at most 53 bits, as on `js` (D-037).
    pub safe_ints: bool,
}

impl Passes {
    /// Every pass.
    pub const ALL: Self = Self {
        spec: true,
        unbox: true,
        nested_closures: false,
        safe_ints: false,
    };

    /// The passes that `levers` leave on, for units lowered for `target`.
    #[must_use]
    pub const fn of(levers: &crate::ReleaseOptions, target: crate::Target) -> Self {
        Self {
            spec: levers.spec,
            unbox: levers.unbox,
            nested_closures: matches!(target, crate::Target::Js),
            safe_ints: matches!(target, crate::Target::Js),
        }
    }
}

/// The budgets of the selection (module docs). Compiler constants, so the
/// build ID covers them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InlineBudget {
    /// The largest callee inlined within the unit's growth.
    pub inline: usize,
    /// The largest callee inlined whatever the unit's growth.
    pub always: usize,
    /// The size no function grows past by inlining.
    pub function: usize,
    /// How much inlining may grow a unit, in percent of its size before.
    pub unit_growth_percent: usize,
    /// The largest function cloned for a call ([`crate::specialize`]).
    pub clone: usize,
    /// How much the clones of one unit may cost together, at least.
    pub clone_unit: usize,
    /// How much the clones of one unit may cost together, in percent of
    /// the unit's size before, when that is more than [`Self::clone_unit`].
    pub clone_unit_percent: usize,
    /// How deep a clone may be made from inside clones: 1 is a clone made
    /// for a call outside clones.
    pub clone_depth: u32,
}

impl InlineBudget {
    /// The release profile's budgets.
    pub const DEFAULT: Self = Self {
        inline: 30,
        always: 8,
        function: crate::lower::SPLIT_SIZE,
        unit_growth_percent: 50,
        clone: 150,
        clone_unit: 300,
        clone_unit_percent: 25,
        clone_depth: 2,
    };
}

/// Inlines the unit's calls of its own functions and cleans up every
/// function (module docs), with [`InlineBudget::DEFAULT`]: the release
/// profile's `inline` lever. The unit stays lowered MIR; the caller
/// validates it again ([`crate::check_lowered`]).
///
/// # Errors
///
/// An [`Ice`] for malformed MIR.
pub fn optimize(unit: &mut MirModule) -> Result<(), Ice> {
    optimize_with(unit, &InlineBudget::DEFAULT)
}

/// [`optimize`] with the budgets `budget`.
///
/// # Errors
///
/// An [`Ice`] for malformed MIR.
pub fn optimize_with(unit: &mut MirModule, budget: &InlineBudget) -> Result<(), Ice> {
    optimize_inner(unit, budget, None, Passes::ALL).map(|_| ())
}

/// Where the inliner finds the bodies of functions that other units
/// define (design T8, T9): the other modules of the build, from memory,
/// and std's bodies by name ([`crate::export::PortableBody`]).
pub trait Bodies: Sync {
    /// The export of `def`, a function another unit defines, in the defs
    /// of the reading unit's build; `None` when it has none.
    fn body(&self, def: DefId) -> Option<Arc<Exported>>;

    /// The export of `def` when the inliner may copy it
    /// ([`Exported::inline`]): what the inliner asks, so a build that
    /// records what its units read of other units learns that only the
    /// flag of an export it may not copy was read, not its body (D-2591).
    fn inline_body(&self, def: DefId) -> Option<Arc<Exported>> {
        self.body(def).filter(|e| e.inline)
    }

    /// The values of the constants whose reads the clean-up folds
    /// ([`crate::fold_consts`], the release profile's `consts` lever):
    /// none unless the build gives them.
    fn consts(&self) -> &crate::fold_consts::ConstValues {
        &NO_CONSTS
    }
}

/// The values of [`Bodies::consts`] when a build folds no constant.
static NO_CONSTS: crate::fold_consts::ConstValues = crate::fold_consts::ConstValues::new();

/// [`optimize`] that also inlines the calls of functions other units
/// define, whose exports `bodies` gives (design T8, T9; module docs):
/// such a callee is a leaf of the unit's call graph, chosen with the same
/// budgets, and its bundle is brought into the unit first
/// ([`crate::export`]): its statics joined to the unit's, its closures
/// renumbered as closures of the host, and the value shims, tuple
/// functions and `dyn` forwarders the unit lacks added. A body from
/// another file takes the call's position (D-1172). The unit's callee
/// declarations, foreign layouts and names are then computed again
/// through `defs`, the whole build's interfaces. Returns the bodies, before
/// their calls got clones, of the functions whose calls got clones
/// ([`crate::specialize`]), in the unit's order: what another unit inlines
/// and clones of them ([`crate::export::exports`]).
///
/// # Errors
///
/// An [`Ice`] for malformed MIR, or a def `defs` cannot see.
pub fn optimize_across(
    unit: &mut MirModule,
    budget: &InlineBudget,
    passes: Passes,
    bodies: &dyn Bodies,
    defs: &Defs<'_>,
) -> Result<Vec<Function>, Ice> {
    optimize_inner(unit, budget, Some((bodies, defs)), passes)
}

/// [`optimize_with`], and with `across`, [`optimize_across`].
fn optimize_inner(
    unit: &mut MirModule,
    budget: &InlineBudget,
    across: Option<(&dyn Bodies, &Defs<'_>)>,
    passes: Passes,
) -> Result<Vec<Function>, Ice> {
    let index = unit.function_index();
    let graph = call_graph(unit, &index);
    let (order, mut in_cycle) = components(&graph);
    with_loops(unit, &mut in_cycle);
    let mut tags = crate::simplify::Known::of(unit);
    tags.set_devirt(passes.spec);
    tags.set_nested_closures(passes.nested_closures);
    tags.set_safe_ints(passes.safe_ints);
    if let Some((bodies, _)) = across {
        tags.set_consts(bodies.consts());
    }
    let callable: Vec<bool> = unit
        .functions
        .iter()
        .zip(&in_cycle)
        .map(|(f, &cycle)| !cycle && is_callee(unit, f))
        .collect();
    // A function in a cycle may be cloned all the same: its clone's calls
    // of itself become calls of the clone.
    let cloneable: Vec<bool> = unit
        .functions
        .iter()
        .map(|f| matches!(f.key, FnKey::Item(_)) && is_callee(unit, f))
        .collect();
    let before = unit
        .functions
        .iter()
        .map(cost)
        .fold(0, usize::saturating_add);
    let mut cx = Inlining {
        index,
        callable,
        budget,
        unit_left: before
            .saturating_mul(budget.unit_growth_percent)
            .checked_div(100)
            .unwrap_or(0),
        across,
        imported: false,
        plain: FxHashMap::default(),
    };
    let mut clones = crate::specialize::Clones::new(before, budget);
    let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for host in order {
        optimize_host(unit, host, &mut cx, &mut tags)?;
        if passes.spec {
            specialize_host(
                unit,
                host,
                &mut cx,
                &cloneable,
                &mut clones,
                &mut tags,
                &mut queue,
            )?;
        }
    }
    // The clones, in creation order: each is inlined into and cleaned up
    // as a host is, and its own calls get clones to the depth allowed.
    while let Some(clone) = queue.pop_front() {
        optimize_host(unit, clone, &mut cx, &mut tags)?;
        specialize_host(
            unit,
            clone,
            &mut cx,
            &cloneable,
            &mut clones,
            &mut tags,
            &mut queue,
        )?;
    }
    // Raw parameters and results of the clones, whose calls are all known
    // (design T14); the clean-up cancels the boxes and unboxes it adds.
    if passes.spec && passes.unbox {
        let keys: Vec<FnKey> = clones.keys().collect();
        for changed in crate::unbox::run(unit, &keys)? {
            if let Some(f) = unit.functions.get_mut(changed) {
                crate::simplify::run(f, &tags)?;
            }
        }
    }
    if passes.nested_closures {
        for f in &mut unit.functions {
            crate::simplify::finish(f, &tags)?;
        }
    }
    if cx.imported
        && let Some((_, defs)) = across
    {
        crate::lower::refresh_tables(unit, defs)?;
    }
    let mut plain: Vec<(usize, Function)> = cx.plain.into_iter().collect();
    plain.sort_unstable_by_key(|&(n, _)| n);
    Ok(plain.into_iter().map(|(_, f)| f).collect())
}

/// Inlines the calls of function `host` of `unit` and cleans it up
/// (module docs): calls of known values become direct first, and when the
/// clean-up after inlining makes more of them, the inliner runs once more.
fn optimize_host(
    unit: &mut MirModule,
    host: usize,
    cx: &mut Inlining<'_, '_>,
    tags: &mut crate::simplify::Known,
) -> Result<(), Ice> {
    // Calls of known closures and function values become calls the
    // inliner sees (design T11).
    if let Some(f) = unit.functions.get_mut(host)
        && is_host(f)
        && crate::simplify::has_indirect_call(f)
    {
        crate::simplify::run(f, tags)?;
    }
    inline_into(unit, host, cx, tags)?;
    cx.sync(unit);
    let Some(f) = unit.functions.get_mut(host) else {
        return Ok(());
    };
    let indirect = crate::simplify::indirect_calls(f);
    crate::simplify::run(f, tags)?;
    // The clean-up made direct calls of indirect ones in inlined bodies (a
    // function value an inlined helper calls): one more round inlines
    // them.
    if crate::simplify::indirect_calls(f) < indirect {
        inline_into(unit, host, cx, tags)?;
        cx.sync(unit);
        if let Some(f) = unit.functions.get_mut(host) {
            crate::simplify::run(f, tags)?;
        }
    }
    Ok(())
}

/// Gives the calls of function `host` of `unit` their clones
/// ([`crate::specialize`]), keeping `host`'s body as it was for export and
/// for the inliner when they change it, and queues the clones made.
fn specialize_host(
    unit: &mut MirModule,
    host: usize,
    cx: &mut Inlining<'_, '_>,
    cloneable: &[bool],
    clones: &mut crate::specialize::Clones,
    tags: &mut crate::simplify::Known,
    queue: &mut std::collections::VecDeque<usize>,
) -> Result<(), Ice> {
    let before = unit.functions.get(host).cloned();
    let src = crate::specialize::Sources {
        index: &cx.index,
        cloneable,
        across: cx.across,
        budget: cx.budget,
    };
    let (made, changed) = crate::specialize::specialize_calls(unit, host, clones, &src, tags)?;
    if changed
        && let Some(f) = before
        && !matches!(f.key, FnKey::Specialized { .. })
    {
        cx.plain.entry(host).or_insert(f);
    }
    // A clone grows the unit, and its own inlining may grow it by the same
    // share as the unit's functions.
    for &n in &made {
        if let Some(f) = unit.functions.get(n) {
            cx.unit_left = cx.unit_left.saturating_add(
                cost(f)
                    .saturating_mul(cx.budget.unit_growth_percent)
                    .checked_div(100)
                    .unwrap_or(0),
            );
        }
    }
    if !made.is_empty() && cx.across.is_some() {
        cx.imported = true;
    }
    cx.sync(unit);
    queue.extend(made);
    Ok(())
}

/// Which functions of `unit` are in a cycle of its call graph, by index
/// into [`MirModule::functions`] (`index` is the unit's
/// [`MirModule::function_index`]), or hold a loop of their own
/// ([`has_loop`]).
pub(crate) fn cycles(unit: &MirModule, index: &FxHashMap<FnKey, usize>) -> Vec<bool> {
    let mut in_cycle = components(&call_graph(unit, index)).1;
    with_loops(unit, &mut in_cycle);
    in_cycle
}

/// Marks in `in_cycle` the functions of `unit` that hold a loop.
fn with_loops(unit: &MirModule, in_cycle: &mut [bool]) {
    for (cycle, f) in in_cycle.iter_mut().zip(&unit.functions) {
        *cycle |= has_loop(f);
    }
}

/// Whether a block of `f` reaches itself again through normal
/// successors: a loop that is no self tail call, which only the stepped
/// bodies of std's intrinsics have (`lower/intrinsic.rs`). Such a
/// function counts as one in a cycle: it is cloned for what its calls
/// know, never inlined, as every other loop of Cheby is a cycle of calls.
/// A clone then gets its own clean-up and inlining, which reach the
/// function value its loop calls; a copy inlined into the caller would
/// not be searched again (module docs).
pub(crate) fn has_loop(f: &Function) -> bool {
    // Depth first from the entry: a successor on the current path is a
    // back edge.
    const UNSEEN: u8 = 0;
    const ON_PATH: u8 = 1;
    const DONE: u8 = 2;
    let mut state = vec![UNSEEN; f.blocks.len()];
    let mut stack: Vec<(usize, Vec<BlockId>)> = Vec::new();
    if let (Some(first), Ok(entry)) = (state.first_mut(), f.block(BlockId::from_u32(0))) {
        *first = ON_PATH;
        stack.push((0, entry.term.successors()));
    }
    while let Some((block, next)) = stack.last_mut() {
        let Some(succ) = next.pop() else {
            if let Some(s) = state.get_mut(*block) {
                *s = DONE;
            }
            stack.pop();
            continue;
        };
        let n = usize::try_from(succ.as_u32()).unwrap_or(usize::MAX);
        match state.get(n).copied() {
            Some(ON_PATH) => return true,
            Some(UNSEEN) => {
                if let Some(s) = state.get_mut(n) {
                    *s = ON_PATH;
                }
                let succs = f
                    .block(succ)
                    .map_or_else(|_| Vec::new(), |b| b.term.successors());
                stack.push((n, succs));
            }
            _ => {}
        }
    }
    false
}

/// The order in which the units of one build are optimized when they
/// inline each other's bodies ([`optimize_across`]): layers of indexes
/// into `units`, each unit after every other unit whose functions it
/// calls directly ([`MirModule::callees`]), so the bodies it inlines are
/// optimized already; a module's tests unit comes after its code unit.
/// Each layer is in the order of `units`, so the units of one layer may
/// be optimized in parallel and the result does not depend on threads
/// (D-264). The modules of a package import no cycle (§7), so no call
/// goes back to a later layer; a call that would is ignored.
#[must_use]
pub fn layers(units: &[MirModule]) -> Vec<Vec<usize>> {
    // The depth of each unit, found depth first in unit order; a unit on
    // the current path is a cycle's back edge, which counts as no edge.
    const UNSEEN: usize = usize::MAX;
    const ON_PATH: usize = usize::MAX - 1;
    let code: FxHashMap<cheby_iface::ModuleId, usize> = units
        .iter()
        .enumerate()
        .filter_map(|(n, u)| match u.unit {
            UnitKind::Code(m) => Some((m, n)),
            UnitKind::Tests(_) | UnitKind::Entries => None,
        })
        .collect();
    let deps: Vec<Vec<usize>> = units
        .iter()
        .enumerate()
        .map(|(n, u)| {
            let mut out: Vec<usize> = u
                .callees
                .iter()
                .filter_map(|c| code.get(&c.def.module).copied())
                .filter(|&d| d != n)
                .collect();
            if let UnitKind::Tests(m) = u.unit {
                out.extend(code.get(&m).copied());
            }
            out.sort_unstable();
            out.dedup();
            out
        })
        .collect();
    let mut depth = vec![UNSEEN; units.len()];
    for root in 0..units.len() {
        if depth.get(root) != Some(&UNSEEN) {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        if let Some(d) = depth.get_mut(root) {
            *d = ON_PATH;
        }
        while let Some(&mut (node, ref mut at)) = stack.last_mut() {
            let succs = deps.get(node).map_or(&[][..], Vec::as_slice);
            if let Some(&next) = succs.get(*at) {
                *at = at.saturating_add(1);
                if depth.get(next) == Some(&UNSEEN) {
                    if let Some(d) = depth.get_mut(next) {
                        *d = ON_PATH;
                    }
                    stack.push((next, 0));
                }
                continue;
            }
            stack.pop();
            let mine = succs
                .iter()
                .filter_map(|&s| depth.get(s).copied())
                .filter(|&d| d < ON_PATH)
                .map(|d| d.saturating_add(1))
                .max()
                .unwrap_or(0);
            if let Some(d) = depth.get_mut(node) {
                *d = mine;
            }
        }
    }
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (n, &d) in depth.iter().enumerate() {
        while out.len() <= d {
            out.push(Vec::new());
        }
        if let Some(layer) = out.get_mut(d) {
            layer.push(n);
        }
    }
    out
}

/// What one unit's inlining reads and spends ([`optimize_inner`]).
struct Inlining<'a, 'b> {
    /// [`MirModule::function_index`] of the unit, kept up to date as
    /// functions join it ([`Inlining::sync`]).
    index: FxHashMap<FnKey, usize>,
    /// Which of the unit's functions may be inlined, by index.
    callable: Vec<bool>,
    budget: &'a InlineBudget,
    /// How much the unit may still grow.
    unit_left: usize,
    /// The bodies of other units, with the build's interfaces.
    across: Option<(&'b dyn Bodies, &'b Defs<'b>)>,
    /// Whether a body of another unit was brought in.
    imported: bool,
    /// The bodies of the unit's functions before their calls got clones,
    /// by index: what the inliner copies of them.
    plain: FxHashMap<usize, Function>,
}

impl Inlining<'_, '_> {
    /// Takes in the functions that joined `unit` since the call graph was
    /// read: the closures, shims and other shared functions of another
    /// unit's bodies. Such a closure may be inlined at a call of it by key
    /// when it does not call itself; the others never are.
    fn sync(&mut self, unit: &MirModule) {
        for (n, f) in unit.functions.iter().enumerate().skip(self.callable.len()) {
            self.index.entry(f.key).or_insert(n);
            self.callable
                .push(matches!(f.key, FnKey::Closure { .. }) && is_callee(unit, f));
        }
    }
}

/// Whether `key` is called only by its owner, in its own unit: a
/// continuation (D-811) or the clone of a call modulo cons (D-2248).
const fn owner_only(key: &FnKey) -> bool {
    matches!(key, FnKey::Continuation { .. } | FnKey::ModCons { .. })
}

/// Whether `f`, a function of `unit`, may be inlined at its direct calls,
/// cycles aside (module docs).
pub(crate) fn is_callee(unit: &MirModule, f: &Function) -> bool {
    match f.key {
        FnKey::Item(def) => {
            // D-1770: a wait that keeps its caller's frame (D-861, D-1059);
            // the other functions that keep it may be inlined (D-2099).
            if unit
                .name(def)
                .is_ok_and(|n| crate::waits::is_wait(&n.module, &n.item))
            {
                return false;
            }
        }
        // A closure's code, called by key where the clean-up knew the
        // closure (design T11), unless it calls its own `self`: a local
        // function's loop.
        FnKey::Closure { .. } => {
            if calls_self(f) {
                return false;
            }
        }
        FnKey::ValueShim(_)
        | FnKey::ConstInit(_)
        | FnKey::Test(_)
        | FnKey::Entry(_)
        | FnKey::Trampoline(_)
        | FnKey::TupleDictFn { .. }
        | FnKey::DynForward { .. }
        | FnKey::IfaceEntry { .. }
        | FnKey::Continuation { .. }
        | FnKey::ModCons { .. }
        | FnKey::Specialized { .. } => return false,
    }
    if check_body(f).is_err() {
        return false;
    }
    let counted_param = |op: &Operand| {
        op.local().is_some_and(|l| {
            f.params.contains(&l) && f.local(l).is_ok_and(|d| d.repr == Repr::Value)
        })
    };
    // A continuation and the clone of a call modulo cons are called only
    // from their own unit, by their owner (D-811, D-2248).
    let names_continuation = |c: &Const| matches!(c, Const::Code(k) if owner_only(k));
    let operand_bad = |op: &Operand| match op {
        Operand::Const(c) => names_continuation(c) || *c == Const::Ctx,
        Operand::Local(_) => false,
    };
    let callee_bad = |c: &Callee| matches!(c, Callee::Code(k) if owner_only(k));
    for b in &f.blocks {
        for s in &b.stmts {
            let (Stmt::Assign { value, .. } | Stmt::Eval(value)) = s else {
                continue;
            };
            if value.operands().iter().any(operand_bad) {
                return false;
            }
            match value {
                Rvalue::CallForeign { args, blocking, .. } => {
                    if *blocking || args.iter().any(counted_param) {
                        return false;
                    }
                }
                // A package's foreign call stays in its wrapper, the one
                // place that converts its values and catches its throw.
                Rvalue::CallJs { callee, .. } if !callee.std => return false,
                Rvalue::Call { callee, .. } if callee_bad(callee) => return false,
                Rvalue::Use(_)
                | Rvalue::Call { .. }
                | Rvalue::CallJs { .. }
                | Rvalue::CallRuntime { .. }
                | Rvalue::Alloc { .. }
                | Rvalue::AllocPlaceholder { .. }
                | Rvalue::InitField { .. }
                | Rvalue::HoleAddr { .. }
                | Rvalue::StoreHole { .. }
                | Rvalue::Field { .. }
                | Rvalue::ReadLayout { .. }
                | Rvalue::LoadConst(_)
                | Rvalue::Box { .. }
                | Rvalue::Unbox { .. }
                | Rvalue::Checked { .. }
                | Rvalue::Compare { .. }
                | Rvalue::FloatArith { .. }
                | Rvalue::Bitwise { .. }
                | Rvalue::FloatNeg { .. }
                | Rvalue::Convert { .. }
                | Rvalue::FloatSqrt { .. }
                | Rvalue::Wrapping { .. }
                | Rvalue::Not(_)
                | Rvalue::ReadTag { .. }
                | Rvalue::DropReuse { .. }
                | Rvalue::AllocReuse { .. } => {}
            }
        }
        if matches!(&b.term, Terminator::TailCall { callee, .. } if callee_bad(callee)) {
            return false;
        }
        let term_ops: Vec<Operand> = match &b.term {
            Terminator::TailCall { args, .. } | Terminator::Goto { args, .. } => args.clone(),
            Terminator::Return(op) => vec![op.clone()],
            Terminator::Branch { cond, .. } => vec![cond.clone()],
            Terminator::Switch { on, .. } => vec![on.clone()],
            Terminator::Panic { message, .. } => message.iter().cloned().collect(),
            Terminator::Unreachable | Terminator::Resume => Vec::new(),
        };
        if term_ops.iter().any(operand_bad) {
            return false;
        }
    }
    true
}

/// Whether `f` calls itself: by its key, by its item, or through its
/// `self` parameter when it is a closure's code.
fn calls_self(f: &Function) -> bool {
    let this = f.params.first().copied();
    let is_self = |c: &Callee| match c {
        Callee::Direct(def) | Callee::Borrowing(def, _) => f.key == FnKey::Item(*def),
        Callee::Code(key) => *key == f.key,
        Callee::Indirect(l) => matches!(f.key, FnKey::Closure { .. }) && Some(*l) == this,
    };
    f.blocks.iter().any(|b| {
        matches!(&b.term, Terminator::TailCall { callee, .. } if is_self(callee))
            || b.stmts.iter().any(|s| {
                matches!(
                    s,
                    Stmt::Assign {
                        value: Rvalue::Call { callee, .. },
                        ..
                    } if is_self(callee)
                )
            })
    })
}

/// The functions each function of `unit` calls or names by key (a
/// closure's code word, [`Const::Code`]), as indexes into
/// [`MirModule::functions`], sorted and without duplicates. A closure
/// counts as a callee of the function that builds it, so the functions it
/// calls come before that function in the order of [`components`].
fn call_graph(unit: &MirModule, index: &FxHashMap<FnKey, usize>) -> Vec<Vec<usize>> {
    let target = |callee: &Callee| -> Option<usize> {
        let key = match callee {
            Callee::Direct(def) | Callee::Borrowing(def, _) => FnKey::Item(*def),
            Callee::Code(key) => *key,
            Callee::Indirect(_) => return None,
        };
        index.get(&key).copied()
    };
    unit.functions
        .iter()
        .map(|f| {
            let mut out: Vec<usize> = Vec::new();
            for b in &f.blocks {
                for s in &b.stmts {
                    let (Stmt::Assign { value, .. } | Stmt::Eval(value)) = s else {
                        continue;
                    };
                    if let Rvalue::Call { callee, .. } = value {
                        out.extend(target(callee));
                    }
                    for op in value.operands() {
                        if let Operand::Const(Const::Code(key)) = op {
                            out.extend(index.get(&key).copied());
                        }
                    }
                }
                if let Terminator::TailCall { callee, .. } = &b.term {
                    out.extend(target(callee));
                }
            }
            out.sort_unstable();
            out.dedup();
            out
        })
        .collect()
}

/// The functions of `graph` in the order of its strongly connected
/// components, callees first (Tarjan's order), each component's members
/// by index; and whether each function is in a cycle (a component of more
/// than one, or a call of itself).
fn components(graph: &[Vec<usize>]) -> (Vec<usize>, Vec<bool>) {
    const UNSEEN: usize = usize::MAX;
    let n = graph.len();
    let mut number = vec![UNSEEN; n];
    let mut low = vec![0_usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0_usize;
    let mut order = Vec::with_capacity(n);
    let mut in_cycle = vec![false; n];
    for root in 0..n {
        if number.get(root) != Some(&UNSEEN) {
            continue;
        }
        // Each frame: a node and the position of its next successor.
        let mut frames: Vec<(usize, usize)> = vec![(root, 0)];
        visit(
            root,
            &mut number,
            &mut low,
            &mut on_stack,
            &mut stack,
            &mut next,
        );
        while let Some(&mut (node, ref mut at)) = frames.last_mut() {
            let succs = graph.get(node).map_or(&[][..], Vec::as_slice);
            if let Some(&succ) = succs.get(*at) {
                *at = at.saturating_add(1);
                if number.get(succ) == Some(&UNSEEN) {
                    visit(
                        succ,
                        &mut number,
                        &mut low,
                        &mut on_stack,
                        &mut stack,
                        &mut next,
                    );
                    frames.push((succ, 0));
                } else if on_stack.get(succ) == Some(&true) {
                    let n_succ = number.get(succ).copied().unwrap_or(UNSEEN);
                    if let Some(l) = low.get_mut(node) {
                        *l = (*l).min(n_succ);
                    }
                }
                continue;
            }
            frames.pop();
            let node_low = low.get(node).copied().unwrap_or(0);
            if let Some(&(parent, _)) = frames.last()
                && let Some(l) = low.get_mut(parent)
            {
                *l = (*l).min(node_low);
            }
            if number.get(node) == Some(&node_low) {
                let mut members = Vec::new();
                while let Some(m) = stack.pop() {
                    if let Some(s) = on_stack.get_mut(m) {
                        *s = false;
                    }
                    members.push(m);
                    if m == node {
                        break;
                    }
                }
                members.sort_unstable();
                let cycle = members.len() > 1
                    || graph
                        .get(node)
                        .is_some_and(|succs| succs.binary_search(&node).is_ok());
                for &m in &members {
                    if let Some(c) = in_cycle.get_mut(m) {
                        *c = cycle;
                    }
                }
                order.extend(members);
            }
        }
    }
    (order, in_cycle)
}

/// Tarjan's first visit of `node`.
fn visit(
    node: usize,
    number: &mut [usize],
    low: &mut [usize],
    on_stack: &mut [bool],
    stack: &mut Vec<usize>,
    next: &mut usize,
) {
    if let Some(n) = number.get_mut(node) {
        *n = *next;
    }
    if let Some(l) = low.get_mut(node) {
        *l = *next;
    }
    *next = next.saturating_add(1);
    if let Some(s) = on_stack.get_mut(node) {
        *s = true;
    }
    stack.push(node);
}

/// The callee of a call the inliner may inline.
enum Target {
    /// A function of the unit, by index.
    Own(usize),
    /// A function of another unit, with its export.
    Other(Arc<Exported>),
}

/// The next direct call of block `b` of `f` from statement `from` on, of a
/// function `cx` may inline: its place and its callee. With
/// `other_only`, only a call of another unit's function counts.
fn next_site(
    f: &Function,
    b: BlockId,
    from: usize,
    cx: &Inlining<'_, '_>,
    other_only: bool,
) -> Option<(SiteAt, Target)> {
    let block = f.blocks.get(b)?;
    let pick = |callee: &Callee| -> Option<Target> {
        let def = match callee {
            Callee::Direct(def) => def,
            // A closure's code called by key (design T11).
            Callee::Code(key) => {
                let at = *cx.index.get(key)?;
                return (*key != f.key && !other_only && cx.callable.get(at) == Some(&true))
                    .then_some(Target::Own(at));
            }
            Callee::Borrowing(..) | Callee::Indirect(_) => return None,
        };
        if f.key == FnKey::Item(*def) {
            return None;
        }
        if let Some(&at) = cx.index.get(&FnKey::Item(*def)) {
            return (!other_only && cx.callable.get(at) == Some(&true)).then_some(Target::Own(at));
        }
        let (bodies, _) = cx.across?;
        bodies.inline_body(*def).map(Target::Other)
    };
    for (i, s) in block.stmts.iter().enumerate().skip(from) {
        if let Stmt::Assign {
            value: Rvalue::Call { callee, .. },
            ..
        } = s
            && let Some(target) = pick(callee)
        {
            return Some((SiteAt::Stmt(i), target));
        }
    }
    if let Terminator::TailCall { callee, .. } = &block.term {
        return pick(callee).map(|target| (SiteAt::Tail, target));
    }
    None
}

/// How much splicing `callee` at a call grows the host (in [`cost`]'s
/// unit): the callee's statements and blocks, and a local for each
/// constant argument that needs one; at a call in a statement also a call
/// for each tail call, and a continuation block for the call it removes.
fn growth(callee: &Function, at: SiteAt, args: &[Operand]) -> usize {
    let tail_calls = callee
        .blocks
        .iter()
        .filter(|b| matches!(b.term, Terminator::TailCall { .. }))
        .count();
    let local_only = local_only_uses(callee);
    let uses = crate::simplify::use_counts(callee);
    // Constants that need a local, and arguments the body never uses,
    // which get a move (an upper bound: a raw argument gets none).
    let locals = callee
        .params
        .iter()
        .zip(args)
        .filter(|&(p, a)| match a {
            Operand::Const(_) => local_only.contains(p),
            Operand::Local(_) => uses.get(p.index()).is_none_or(|&n| n == 0),
        })
        .count();
    let body = cost(callee).saturating_add(locals);
    match at {
        SiteAt::Stmt(_) => body.saturating_add(tail_calls),
        SiteAt::Tail => body,
    }
}

/// The arguments of the call at `at` in block `b` of `f`.
fn site_args(f: &Function, b: BlockId, at: SiteAt) -> Vec<Operand> {
    let Some(block) = f.blocks.get(b) else {
        return Vec::new();
    };
    match at {
        SiteAt::Stmt(i) => match block.stmts.get(i) {
            Some(Stmt::Assign {
                value: Rvalue::Call { args, .. },
                ..
            }) => args.clone(),
            _ => Vec::new(),
        },
        SiteAt::Tail => {
            if let Terminator::TailCall { args, .. } = &block.term {
                args.clone()
            } else {
                Vec::new()
            }
        }
    }
}

/// Whether `f` may be inlined into: a counted Cheby function without
/// unwind edges whose code is its own. A value shim, a tuple function or
/// a `dyn` forwarder is defined by every unit that needs it, and every
/// copy of its symbol must be the same (D-918), so it is never changed.
pub(crate) fn is_host(f: &Function) -> bool {
    f.abi == Abi::Cheby
        && !f.precounted
        && f.blocks.iter().all(|b| b.unwind.is_empty())
        && !matches!(
            f.key,
            FnKey::ValueShim(_)
                | FnKey::TupleDictFn { .. }
                | FnKey::DynForward { .. }
                | FnKey::IfaceEntry { .. }
                | FnKey::Trampoline(_)
                | FnKey::Entry(_)
        )
}

/// How [`inline_into`] searches a block of the host.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scan {
    /// Every call: the host's own blocks and the continuations.
    All,
    /// Only calls of other units' functions: a body of another unit,
    /// copied once, whose own unit may have left such a call for its
    /// budgets (std's `log::info_at` calls `log::write_at`). Its copies
    /// are searched no more, so growth cannot compound.
    Other,
    /// Nothing: a body of the unit's own, which was optimized before the
    /// host, or a body copied at the second level.
    No,
}

/// Inlines the calls of function `host` of `unit` that the budgets allow
/// (module docs), searching its own blocks, the continuations and, for
/// calls of other units' functions only, the bodies of other units it
/// copied ([`Scan`]). A body of another unit is brought into the unit
/// first ([`import`]), and the layouts it names join `tags`.
fn inline_into(
    unit: &mut MirModule,
    host: usize,
    cx: &mut Inlining<'_, '_>,
    tags: &mut crate::simplify::Known,
) -> Result<(), Ice> {
    let Some(f) = unit.functions.get(host) else {
        return Ok(());
    };
    if !is_host(f) {
        return Ok(());
    }
    let mut scan = vec![Scan::All; f.blocks.len()];
    // The reuse pairs of the host as it is, cleaned up: computed when a
    // splice that would join returns is weighed, again after a splice.
    let mut pairs_now: Option<usize> = None;
    let mut b = 0_usize;
    while let Some(&how) = scan.get(b) {
        if how == Scan::No {
            b = b.saturating_add(1);
            continue;
        }
        let id = block_id(b)?;
        let mut from = 0_usize;
        loop {
            let Some(f) = unit.functions.get(host) else {
                return Ok(());
            };
            let Some((at, target)) = next_site(f, id, from, cx, how == Scan::Other) else {
                break;
            };
            let body: &Function = match &target {
                Target::Own(callee) => {
                    match cx.plain.get(callee).or_else(|| unit.functions.get(*callee)) {
                        Some(body) => body,
                        None => break,
                    }
                }
                Target::Other(export) => &export.function,
            };
            let size = cost(body);
            let grows = growth(body, at, &site_args(f, id, at));
            let fits = cost(f).saturating_add(grows) <= cx.budget.function;
            let tiny = size <= cx.budget.always;
            let mut accepted =
                fits && (tiny || (size <= cx.budget.inline && grows <= cx.unit_left));
            if accepted && matches!(at, SiteAt::Stmt(_)) && body.blocks.len() > 1 {
                let positions = match &target {
                    Target::Other(export)
                        if export.source.is_none() || export.source != unit.source =>
                    {
                        CopiedPositions::AtCall
                    }
                    Target::Own(_) | Target::Other(_) => CopiedPositions::Own,
                };
                let call = CallSite { block: id, at };
                accepted = keeps_reuse(unit, host, call, body, positions, tags, &mut pairs_now)?;
            }
            let copied = match (&target, accepted) {
                (_, false) => None,
                (Target::Own(_), true) => Some((body.clone(), CopiedPositions::Own)),
                (Target::Other(export), true) => {
                    let Some((_, defs)) = cx.across else { break };
                    import(unit, host, id, at, export, defs, tags)?
                }
            };
            let Some((body, positions)) = copied else {
                match at {
                    SiteAt::Stmt(i) => {
                        from = i.saturating_add(1);
                        continue;
                    }
                    SiteAt::Tail => break,
                }
            };
            let copied_scan = match (&target, how) {
                (Target::Other(_), Scan::All) => Scan::Other,
                (Target::Other(_) | Target::Own(_), _) => Scan::No,
            };
            if matches!(target, Target::Other(_)) {
                cx.imported = true;
            }
            let (locs, frame) = copied_how(unit, &target, &body, cx)?;
            let f = unit
                .functions
                .get_mut(host)
                .ok_or_else(|| Ice::new("inline: the host"))?;
            let spliced = splice_with(
                f,
                CallSite { block: id, at },
                &body,
                positions,
                locs,
                frame.as_ref(),
            )?;
            pairs_now = None;
            if !tiny {
                cx.unit_left = cx.unit_left.saturating_sub(grows);
            }
            // The rest of the call's block is searched as the block was.
            if spliced.cont.is_some() {
                scan.push(how);
            }
            scan.extend(std::iter::repeat_n(copied_scan, spliced.body.len()));
            break;
        }
        b = b.saturating_add(1);
    }
    Ok(())
}

/// How the calls of `body`, the body of `target`, are located once copied
/// into a function of `unit` (D-2099), and the frame of the inlined call
/// ([`frame_of`]).
///
/// # Errors
///
/// As [`frame_of`].
fn copied_how(
    unit: &MirModule,
    target: &Target,
    body: &Function,
    cx: &Inlining<'_, '_>,
) -> Result<(CopiedLocs, Option<Frame>), Ice> {
    let defs = cx.across.map(|(_, defs)| defs);
    Ok(match (target, defs) {
        (Target::Other(export), Some(defs)) if locates_at_call(unit, export, defs) => (
            CopiedLocs::AtCall,
            frame_of(unit, body, Some(export), Some(defs))?,
        ),
        (Target::Other(export), _) => (CopiedLocs::Own, frame_of(unit, body, Some(export), defs)?),
        (Target::Own(_), _) => (CopiedLocs::Own, frame_of(unit, body, None, defs)?),
    })
}

/// The frame of an inlined call of `body` in `unit` (D-2606, D-2607):
/// the display name its frame would have (D-1041), which is `export`'s
/// function for a body from another unit, and whether its own calls are
/// located, as lowering decides for the unit that wrote it (D-856, D-870):
/// a body of package `std`, a closure copied from one and a clone of one
/// are not, the code and the tests of any other module are, and so are
/// std's tests. `None` for code without a name, which a backtrace never
/// shows. Without `defs` (a unit inlined on its own, in tests), names are
/// the unit's and every function is located.
///
/// # Errors
///
/// An [`Ice`] if no name is known for a def the name needs.
fn frame_of(
    unit: &MirModule,
    body: &Function,
    export: Option<&Exported>,
    defs: Option<&Defs<'_>>,
) -> Result<Option<Frame>, Ice> {
    let in_std = |module| {
        defs.is_some_and(|defs| {
            defs.modules
                .try_get(module)
                .is_ok_and(|info| info.package == PackageId::STD)
        })
    };
    let name_of = |def| match defs {
        Some(defs) => defs.name(def),
        None => unit.name(def).cloned(),
    };
    let tests = matches!(unit.unit, UnitKind::Tests(_));
    let (name, located) = if let Some(export) = export {
        (
            crate::display::display_name(FnKey::Item(export.def), None, false, name_of)?,
            !in_std(export.def.module),
        )
    } else {
        let origin = match body.key {
            FnKey::Specialized { origin, .. } => Some(origin),
            FnKey::Closure { .. } => body.copied_from.map(|(def, _)| def),
            FnKey::Item(_)
            | FnKey::Test(_)
            | FnKey::ConstInit(_)
            | FnKey::Continuation { .. }
            | FnKey::ModCons { .. }
            | FnKey::ValueShim(_)
            | FnKey::TupleDictFn { .. }
            | FnKey::DynForward { .. }
            | FnKey::IfaceEntry { .. }
            | FnKey::Trampoline(_)
            | FnKey::Entry(_) => None,
        };
        let located = match (origin, unit.unit) {
            (Some(def), _) => !in_std(def.module),
            (None, UnitKind::Code(module)) => !in_std(module),
            (None, UnitKind::Tests(_) | UnitKind::Entries) => true,
        };
        let name = crate::display::display_name(body.key, body.copied_from, tests, name_of)?;
        (name, located)
    };
    Ok(name.map(|name| Frame {
        name: name.into(),
        located,
    }))
}

/// Whether the calls copied from `export`'s body into a function of `unit`
/// take the inlined call's location ([`CopiedLocs::AtCall`], D-2099): the
/// export is a function of package `std` and `unit` is code outside it,
/// or the tests of a module, std's included, whose calls are located as a
/// user's are (D-870). Since std's code units record no call location, the
/// choice changes a build only if std ever records them.
pub(crate) fn locates_at_call(unit: &MirModule, export: &Exported, defs: &Defs<'_>) -> bool {
    let in_std = |module| {
        defs.modules
            .try_get(module)
            .is_ok_and(|info| info.package == PackageId::STD)
    };
    let host_in_std = match unit.unit {
        UnitKind::Code(module) => in_std(module),
        UnitKind::Tests(_) | UnitKind::Entries => false,
    };
    !host_in_std && in_std(export.def.module)
}

/// Whether splicing `body` at `site` of function `host` of `unit` keeps
/// the reuse the host has (D-839): the pairs of drops and allocations
/// counting and reuse would make, with the host cleaned up before and
/// after, on copies. A splice at a call in a statement of a body of
/// several blocks puts a join between the call's block and the rest of
/// it: the body's own join or its exits meeting in the continuation. Reuse
/// carries a dropped object's block only into blocks with one
/// predecessor, so a node rebuilt after the call
/// (`std::sorted_map::insert`'s `Bin` after `count_entries`) would
/// allocate again. `pairs_now` caches the host's count until the host
/// changes.
fn keeps_reuse(
    unit: &MirModule,
    host: usize,
    site: CallSite,
    body: &Function,
    positions: CopiedPositions,
    tags: &crate::simplify::Known,
    pairs_now: &mut Option<usize>,
) -> Result<bool, Ice> {
    let Some(f) = unit.functions.get(host) else {
        return Ok(true);
    };
    let before = if let Some(n) = *pairs_now {
        n
    } else {
        let mut copy = f.clone();
        crate::simplify::run(&mut copy, tags)?;
        let n = crate::reuse::pair_count(unit, &copy);
        *pairs_now = Some(n);
        n
    };
    if before == 0 {
        return Ok(true);
    }
    let mut trial = f.clone();
    splice(&mut trial, site, body, positions)?;
    crate::simplify::run(&mut trial, tags)?;
    Ok(crate::reuse::pair_count(unit, &trial) >= before)
}

/// The def whose closures a host's closures are: a top-level function's,
/// a closure's or continuation's owner, a constant's, a test's.
pub(crate) const fn closure_owner(key: FnKey) -> Option<DefId> {
    match key {
        FnKey::Item(d)
        | FnKey::Closure { owner: d, .. }
        | FnKey::Continuation { owner: d, .. }
        | FnKey::ModCons { owner: d, .. }
        | FnKey::Specialized { owner: d, .. }
        | FnKey::ConstInit(d)
        | FnKey::Test(d) => Some(d),
        FnKey::ValueShim(_)
        | FnKey::TupleDictFn { .. }
        | FnKey::DynForward { .. }
        | FnKey::IfaceEntry { .. }
        | FnKey::Trampoline(_)
        | FnKey::Entry(_) => None,
    }
}

/// Brings the bundle of `export` into `unit` for its call at `at` in
/// block `block` of function `host` (module docs of [`crate::export`]):
/// its statics joined to the unit's, each static of the same kind, module
/// and name being the same object (D-523); its closures renumbered after
/// the host owner's, each keeping the name it had in the bundle
/// ([`Function::copied_from`]); the shared functions the unit lacks added. Returns
/// the function to splice and where its positions come from: its own
/// when its unit is in the host's file, the call's otherwise. `None`, with
/// the unit unchanged, when a static of the bundle has another's symbol
/// with other contents, or the host has no closure owner.
#[expect(
    clippy::too_many_lines,
    reason = "the steps of the import, in their order"
)]
pub(crate) fn import(
    unit: &mut MirModule,
    host: usize,
    block: BlockId,
    at: SiteAt,
    export: &Exported,
    defs: &Defs<'_>,
    tags: &mut crate::simplify::Known,
) -> Result<Option<(Function, CopiedPositions)>, Ice> {
    let host_fn = unit
        .functions
        .get(host)
        .ok_or_else(|| Ice::new("inline: the host"))?;
    let Some(owner) = closure_owner(host_fn.key) else {
        return Ok(None);
    };
    // The statics: each bundle static's id in the unit, the new ones
    // appended in the bundle's order.
    let mut ids: Vec<StaticId> = Vec::with_capacity(export.statics.len());
    let mut added: Vec<StaticObject> = Vec::new();
    for object in &export.statics {
        let mut copy = object.clone();
        let mut remap = |id: StaticId| {
            ids.get(id.index())
                .copied()
                .ok_or_else(|| Ice::new("inline: a static names a later one"))
        };
        crate::export::rewrite_static(&mut copy, &mut remap)?;
        let existing = unit
            .statics
            .iter()
            .chain(&added)
            .find(|s| s.kind == copy.kind && s.module == copy.module && s.name == copy.name);
        match existing {
            Some(s)
                if s.layout == copy.layout
                    && s.fields == copy.fields
                    && s.strings == copy.strings =>
            {
                ids.push(s.id);
            }
            Some(_) => return Ok(None),
            None => {
                let n = unit.statics.len().saturating_add(added.len());
                copy.id =
                    StaticId::from_u32(u32::try_from(n).map_err(|_| Ice::new("too many statics"))?);
                ids.push(copy.id);
                added.push(copy);
            }
        }
    }
    // The closures: numbered after the owner's closures in the unit.
    let next = unit
        .functions
        .iter()
        .filter_map(|f| match f.key {
            FnKey::Closure { owner: o, index } if o == owner => index.checked_add(1),
            FnKey::Item(_)
            | FnKey::ValueShim(_)
            | FnKey::Closure { .. }
            | FnKey::ConstInit(_)
            | FnKey::Test(_)
            | FnKey::Entry(_)
            | FnKey::Trampoline(_)
            | FnKey::TupleDictFn { .. }
            | FnKey::DynForward { .. }
            | FnKey::IfaceEntry { .. }
            | FnKey::Continuation { .. }
            | FnKey::ModCons { .. }
            | FnKey::Specialized { .. } => None,
        })
        .max()
        .unwrap_or(0);
    let mut keys: FxHashMap<FnKey, FnKey> = FxHashMap::default();
    for (n, c) in export.closures.iter().enumerate() {
        let index = u32::try_from(n)
            .ok()
            .and_then(|n| next.checked_add(n))
            .ok_or_else(|| Ice::new("too many closures"))?;
        keys.insert(c.key, FnKey::Closure { owner, index });
    }
    // The helpers of a clone's body: numbered as the unit's clones are,
    // after them ([`crate::specialize`]).
    let next_clone = crate::specialize::next_index(unit);
    for (n, h) in export.helpers.iter().enumerate() {
        let index = u32::try_from(n)
            .ok()
            .and_then(|n| next_clone.checked_add(n))
            .ok_or_else(|| Ice::new("too many clones"))?;
        let origin = match h.key {
            FnKey::Specialized { origin, .. } => origin,
            FnKey::Item(_)
            | FnKey::ValueShim(_)
            | FnKey::Closure { .. }
            | FnKey::ConstInit(_)
            | FnKey::Test(_)
            | FnKey::Entry(_)
            | FnKey::Trampoline(_)
            | FnKey::TupleDictFn { .. }
            | FnKey::DynForward { .. }
            | FnKey::IfaceEntry { .. }
            | FnKey::Continuation { .. }
            | FnKey::ModCons { .. } => export.def,
        };
        keys.insert(
            h.key,
            FnKey::Specialized {
                owner,
                index,
                origin,
            },
        );
    }
    let same_file = export.source.is_some() && export.source == unit.source;
    let call_pos = host_fn
        .block(block)
        .map(|b| match at {
            SiteAt::Stmt(i) => b.pos_at(i),
            SiteAt::Tail => b.term_pos(),
        })
        .ok()
        .and_then(|r| host_fn.positions.get(r));
    let span = host_fn.span;
    let mut remap_static = |id: StaticId| {
        ids.get(id.index())
            .copied()
            .ok_or_else(|| Ice::new("inline: a static outside the bundle"))
    };
    let mut rekey = |k: FnKey| keys.get(&k).copied().unwrap_or(k);
    let mut new_functions: Vec<Function> = Vec::new();
    for c in export.closures.iter().chain(&export.helpers) {
        let mut copy = c.clone();
        // A closure keeps the name it had where it was written (D-2019,
        // refining D-1234): its key becomes the host's, so it is named by the key
        // it had in the bundle, or by the one that key had kept.
        if let FnKey::Closure { owner, index } = c.key {
            copy.copied_from = c.copied_from.or(Some((owner, index)));
        }
        crate::export::rewrite_function(&mut copy, &mut rekey, &mut remap_static)?;
        copy.span = span;
        copy.sites.clear();
        if !same_file {
            at_position(&mut copy, call_pos);
        }
        new_functions.push(copy);
    }
    for shared in &export.shared {
        let present = unit
            .functions
            .iter()
            .chain(&new_functions)
            .any(|f| f.key == shared.key);
        if present {
            continue;
        }
        let mut copy = shared.clone();
        crate::export::rewrite_function(&mut copy, &mut rekey, &mut remap_static)?;
        copy.span = span;
        copy.sites.clear();
        if !same_file {
            // A unit's own copy of a shim of another file's function has
            // no positions (D-1170): the same as lowering would give it.
            clear_positions(&mut copy);
        }
        new_functions.push(copy);
    }
    let mut body = export.function.clone();
    crate::export::rewrite_function(&mut body, &mut rekey, &mut remap_static)?;
    body.sites.clear();
    let mut layouts_of: Vec<Function> = new_functions.clone();
    layouts_of.push(body.clone());
    let (layouts, callees) = crate::lower::tables_of(&layouts_of, &added, defs)?;
    tags.extend(&layouts);
    // The unit knows the layouts at once, so the reuse the inliner weighs
    // in the bodies it copies is counted (`keeps_reuse`); the tables are
    // computed again at the end.
    for d in layouts {
        if unit.layout(d.layout).is_none() {
            unit.foreign_layouts.push(d);
        }
    }
    unit.foreign_layouts.sort_by_key(|d| d.layout);
    tags.add_callees(&callees);
    tags.add_statics(&added);
    tags.add_functions(&new_functions);
    unit.statics.extend(added);
    unit.functions.extend(new_functions);
    let positions = if same_file {
        CopiedPositions::Own
    } else {
        CopiedPositions::AtCall
    };
    Ok(Some((body, positions)))
}

/// Gives every statement and terminator of `f` the position `pos`, its
/// entry's too, or none when `pos` is `None`: a function copied from
/// another file, whose line table names one file (D-1172).
fn at_position(f: &mut Function, pos: Option<Pos>) {
    if !f.positions.scopes.is_empty() {
        // The inline scopes stay, with every entry at the call's line
        // (D-2607).
        f.positions.relocate(pos);
        return;
    }
    let Some(pos) = pos else {
        clear_positions(f);
        return;
    };
    let entry = PosRef::from_bits(1);
    f.positions = crate::positions::Positions {
        table: vec![pos],
        entry,
        ..crate::positions::Positions::default()
    };
    for b in &mut f.blocks {
        b.pos = vec![entry; b.stmts.len().saturating_add(1)];
    }
}

/// Removes every source position of `f`, or with inline scopes, every
/// line, keeping the scopes (D-2607).
pub(crate) fn clear_positions(f: &mut Function) {
    if !f.positions.scopes.is_empty() {
        f.positions.relocate(None);
        return;
    }
    f.positions = crate::positions::Positions::default();
    for b in &mut f.blocks {
        b.pos.clear();
    }
}
