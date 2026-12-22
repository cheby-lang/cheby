//! The memory facts of a package's own functions, for the language server
//! (D-1416 to D-1425): what each allocation reuses, which updates of a
//! list, map, set or string copy, which recursive calls are tail calls,
//! and what a function does with its parameters.
//!
//! The facts are read from the MIR of `backend::lower_analysis` after the
//! unwind pass, the MIR that `cheby run` compiles and `--reuse-report`
//! reads, so the two agree on every line they share (D-1416, D-1417).
//! Nothing here changes a mask, the code or the report. What the report
//! does not say is worked out beside it:
//!
//! - A candidate that is "used again later or released elsewhere" is told
//!   apart: part of the new value, moved before, used later or released
//!   elsewhere, the last three with the place (D-1419).
//! - A call of an in-place kernel that will copy has its reason, also in
//!   tail position (D-1418).
//! - A parameter that a function updates in place, found by a fixed point
//!   over the package, and a call that passes a shared value there
//!   (D-1424).
//! - Each call inside a call cycle, as `tail` or `not tail`, read from
//!   [`Terminator::TailCall`] (D-1423).
//!
//! The facts are stored per item, a top-level function with a body, with
//! offsets relative to the item's first character and in normalized text
//! (D-1412, D-1422, D-2376). [`item_ranges`] gives the items of a tree, so the
//! child, which reads the saved file, and the server, which has the live
//! tree, hash the same text ([`item_key`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cheby_diag::{FileId, SourceMap, Span, TextRange, TextSize};
use cheby_iface::{DefId, Ice, Idx, ModuleId};
use cheby_mir::ir::{Rvalue, UseKind};
use cheby_mir::reuse::{ReuseDecision, ReuseReason};
use cheby_mir::{
    BlockId, Callee, Const, FnKey, Function, LayoutRef, Local, MirModule, Operand, PosRef, RcMode,
    Repr, Stmt, Terminator,
};
use cheby_syntax::SyntaxTree;
use cheby_syntax::ast::{AstNode, AstToken, Item, SourceFile};
use cheby_types::thir;

use super::plain::normalized_key;
use crate::cache::Hash128;
use crate::frontend::Frontend;
use crate::reuse_report::{
    Flow, Held, InPlaceCall, Types, built_value, definitions, describe, in_place_call, mentions,
    normally_reachable, used_after,
};

/// The memory facts of one module file's items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModuleItems {
    /// The module's file.
    pub(crate) file: FileId,
    /// Its functions with a body, in file order.
    pub(crate) items: Vec<ItemFacts>,
}

/// The memory facts of one top-level function (D-1422).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemFacts {
    /// The function's name.
    pub name: String,
    /// [`item_key`] of the item's text: a fact shows only where the live
    /// item has this key.
    pub hash: Hash128,
    /// Whether the function, or a closure or local function in it, is part
    /// of a call cycle (D-1423): the items the lens calls hot.
    pub recursive: bool,
    /// The facts, by range.
    pub facts: Vec<Fact>,
    /// The named parameters that hold a counted value, in order.
    pub params: Vec<ParamFact>,
    /// The named values that the function releases itself, in source order.
    pub drops: Vec<DropFact>,
    /// What each closure or local function holds, in source order.
    pub captures: Vec<CaptureFact>,
    /// The function's MIR and its closures', as `cheby_mir::dump_function`
    /// prints it, if [`MirText`] gives it one.
    pub mir: Option<String>,
}

/// One memory fact at a place of an item.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fact {
    /// The expression it is about, relative to the item.
    pub range: TextRange,
    /// What it says.
    pub kind: FactKind,
    /// Where the value is used, moved or released, relative to the item.
    pub place: Option<TextSize>,
}

/// What a [`Fact`] says. A value is in the words of `--reuse-report`: a name
/// in backticks, or "a temporary value".
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FactKind {
    /// An allocation of a constructor with fields or of a tuple.
    Alloc {
        /// What it builds.
        built: String,
        /// The value it reuses or does not reuse, if there is one.
        source: Option<String>,
        /// Whether it reuses it, and why not.
        outcome: AllocOutcome,
    },
    /// A call of a kernel that updates its first argument in place when
    /// that is unique (D-1418).
    Update {
        /// The kernel as a program writes it, `map::insert`.
        kernel: String,
        /// Its first argument.
        value: String,
        /// Why it copies; `None` when it updates in place if the value is
        /// unique at run time.
        copies: Option<CopyReason>,
        /// What a copy costs.
        cost: CopyCost,
    },
    /// A call that passes a shared value to a parameter its function
    /// updates in place (D-1424).
    Pass {
        /// The function called.
        function: String,
        /// Its parameter.
        param: String,
        /// The argument.
        value: String,
        /// Why the update copies.
        copies: CopyReason,
        /// What the copy costs.
        cost: CopyCost,
    },
    /// A call inside a call cycle (D-1423).
    Recursion {
        /// The function called.
        callee: String,
        /// Whether it is a tail call.
        tail: TailKind,
    },
}

/// Whether an allocation reuses a value, and why not (D-1419).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AllocOutcome {
    /// It writes over the source when that is unique at run time.
    Reused,
    /// The source becomes part of the new value.
    PartOfNew,
    /// The source was given away before.
    Moved,
    /// The source is used after the allocation.
    UsedLater,
    /// The source is released at another place.
    ReleasedElsewhere,
    /// The source belongs to the caller.
    Borrowed,
    /// The source is a constant.
    Constant,
    /// No value of the same size dies before it.
    NoCandidate,
}

/// Why an update copies (D-1418).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CopyReason {
    /// The value is used after the call.
    UsedLater,
    /// Another value still holds it: its name as [`FactKind`] writes one.
    HeldBy(String),
    /// The same call takes it twice.
    PassedTwice,
    /// It is a constant, which is never unique.
    Constant,
    /// It belongs to the caller.
    Borrowed,
}

/// What a copy costs (D-1418).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CopyCost {
    /// The whole value: a `String` or `Bytes`.
    Whole,
    /// The nodes on the path to the change: a `List`, `Map` or `Set`.
    Path,
}

/// Whether a call in a cycle is a tail call (D-1423).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TailKind {
    /// It replaces the caller's frame.
    Tail,
    /// It does, after the caller builds the value around it (§5.15.4).
    ModuloCons,
    /// It keeps the caller's frame.
    NotTail,
}

/// Which surfaces show a fact (D-1420).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// An update that copies.
    Copy,
    /// An allocation that could reuse a value and does not.
    Miss,
    /// An update or an allocation that writes in place.
    InPlace,
    /// An allocation with nothing to reuse.
    Fresh,
    /// A call in a cycle.
    Tail,
}

impl FactKind {
    /// The fact's tier (D-1420, D-2376). A constant and a value that becomes part
    /// of the new one are no miss: nothing dies there to write over.
    #[must_use]
    pub const fn tier(&self) -> Tier {
        match self {
            Self::Alloc { outcome, .. } => match outcome {
                AllocOutcome::Reused => Tier::InPlace,
                AllocOutcome::Moved
                | AllocOutcome::UsedLater
                | AllocOutcome::ReleasedElsewhere
                | AllocOutcome::Borrowed => Tier::Miss,
                AllocOutcome::PartOfNew | AllocOutcome::Constant | AllocOutcome::NoCandidate => {
                    Tier::Fresh
                }
            },
            Self::Update { copies, .. } => match copies {
                Some(_) => Tier::Copy,
                None => Tier::InPlace,
            },
            Self::Pass { .. } => Tier::Copy,
            Self::Recursion { .. } => Tier::Tail,
        }
    }
}

/// What a function does with one parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamFact {
    /// The parameter's name.
    pub name: String,
    /// Whether the function borrows it, so the caller keeps it (D-715).
    pub borrowed: bool,
    /// The kernel that updates it in place, if one does (D-1424), as a
    /// program writes it.
    pub updated_by: Option<String>,
}

/// A value the function releases.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DropFact {
    /// Where, relative to the item: the start of the expression before or
    /// after which it happens, or the closing brace of the block
    /// at whose end it happens.
    pub at: TextSize,
    /// The value's name.
    pub name: String,
}

/// What a closure or local function holds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CaptureFact {
    /// The closure, relative to the item.
    pub range: TextRange,
    /// The names of the values it captures, in the order it holds them.
    pub names: Vec<String>,
}

/// Which items' facts hold their MIR text ([`ItemFacts::mir`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirText {
    /// Every item's, in the package's build order, up to this many bytes in
    /// all. An item that does not fit has none.
    UpTo(usize),
    /// One item's.
    Item {
        /// The module's path, `app::shapes`.
        module: String,
        /// The function's name.
        item: String,
    },
}

impl MirText {
    /// Whether `text`, MIR of the function `item` of `module`, is wanted,
    /// taking its size from what is left.
    fn take(&mut self, module: &str, item: &str, text: &str) -> bool {
        match self {
            Self::UpTo(left) => match left.checked_sub(text.len()) {
                Some(rest) => {
                    *left = rest;
                    true
                }
                None => false,
            },
            Self::Item {
                module: wanted_module,
                item: wanted,
            } => wanted_module == module && wanted == item,
        }
    }
}

/// The top-level functions with a body of `tree`, in order, each with its
/// name and its range: from its first token, its attributes and `pub`
/// included and its doc comment not, to its closing brace.
#[must_use]
pub fn item_ranges(tree: &SyntaxTree) -> Vec<(String, TextRange)> {
    let Some(file) = SourceFile::cast(tree.root()) else {
        return Vec::new();
    };
    file.items()
        .filter_map(|item| {
            let Item::Fn(decl) = item else {
                return None;
            };
            let end = decl.body()?.syntax().text_range().end();
            let start = decl
                .syntax()
                .first_significant_token()?
                .text_range()
                .start();
            Some((
                decl.name()?.text().to_owned(),
                TextRange::new(start, end.max(start)),
            ))
        })
        .collect()
}

/// The key of an item whose text in `text` is `range`: the hash of its
/// normalized text (D-1412, D-1422).
#[must_use]
pub fn item_key(text: &str, range: TextRange) -> Option<Hash128> {
    range.slice(text).map(normalized_key)
}

/// The memory facts of `front`'s package, by module in build order
/// (module docs), or `None` when the reference counting that the
/// environment chose reuses nothing (`CHEBY_RC=naive`, D-746).
///
/// # Errors
///
/// An [`Ice`] if a module does not lower.
pub(crate) fn package_facts(
    front: &Frontend,
    sources: &SourceMap,
    mir: cheby_mir::MirOptions,
    mut text: MirText,
) -> Result<Option<Vec<ModuleItems>>, Ice> {
    if mir.rc == RcMode::Naive {
        return Ok(None);
    }
    let mir = cheby_mir::MirOptions {
        record_sites: true,
        ..mir
    };
    let units = crate::backend::lower_analysis(front, sources, &mir)?;
    let types = Types {
        table: &front.globals.types,
        interfaces: &front.set,
    };
    let package = Package::new(front, &types, &units)?;
    let mut out = Vec::with_capacity(units.len());
    for unit in &units {
        let Some(places) = unit.module().and_then(|m| Places::of(front, sources, m)) else {
            continue;
        };
        out.push(ModuleItems {
            file: places.file,
            items: package.module_items(unit, &places, &mut text)?,
        });
    }
    Ok(Some(out))
}

/// The text side of one module: its items, and where its calls are.
struct Places<'a> {
    file: FileId,
    text: &'a str,
    source: &'a cheby_diag::SourceFile,
    items: Vec<(String, TextRange)>,
    /// By the start of a call expression, the end of the longest one that
    /// starts there, an operator being one: a tail call is the outermost
    /// call at its start, as in `a |> f |> g`.
    calls: BTreeMap<TextSize, TextSize>,
    /// By the start of a block, its closing brace.
    blocks: BTreeMap<TextSize, TextSize>,
}

impl<'a> Places<'a> {
    fn of(front: &Frontend, sources: &'a SourceMap, module: ModuleId) -> Option<Self> {
        let file = front.modules.get(module)?.file?;
        let source = sources.file(file)?;
        let parse = cheby_syntax::parse(file, source.text_arc());
        let (tree, _) = parse.into_parts();
        let mut calls: BTreeMap<TextSize, TextSize> = BTreeMap::new();
        let mut blocks: BTreeMap<TextSize, TextSize> = BTreeMap::new();
        for f in &front.checked(module)?.thir.fns {
            for expr in f.body.iter().flat_map(|body| body.exprs.iter()) {
                let call = matches!(
                    expr.kind,
                    thir::ExprKind::Call { .. } | thir::ExprKind::Binary { .. }
                );
                if matches!(expr.kind, thir::ExprKind::Block { .. })
                    && expr.span.file == file
                    && let Some(last) = expr.span.range.end().checked_sub(TextSize::from(1_u8))
                {
                    blocks.insert(expr.span.range.start(), last);
                }
                if call && expr.span.file == file {
                    let end = calls.entry(expr.span.range.start()).or_default();
                    *end = (*end).max(expr.span.range.end());
                }
            }
        }
        Some(Self {
            file,
            text: source.text(),
            source,
            items: item_ranges(&tree),
            calls,
            blocks,
        })
    }

    /// The item whose text holds `at`.
    fn item_at(&self, at: TextSize) -> Option<usize> {
        let next = self.items.partition_point(|(_, r)| r.start() <= at);
        let index = next.checked_sub(1)?;
        (at < self.items.get(index)?.1.end()).then_some(index)
    }

    /// The offset of the position `r` of `f`.
    fn offset(&self, f: &Function, r: PosRef) -> Option<TextSize> {
        let pos = f.positions.get(r)?;
        let line = self.source.line_index().line_range(self.text, pos.line)?;
        let before: usize = line
            .slice(self.text)?
            .chars()
            .take(usize::try_from(pos.column.checked_sub(1)?).ok()?)
            .map(char::len_utf8)
            .sum();
        line.start().checked_add(TextSize::try_from(before).ok()?)
    }

    /// The call expression at `at`.
    fn call_at(&self, at: TextSize) -> Option<TextRange> {
        self.calls.get(&at).map(|&end| TextRange::new(at, end))
    }
}

/// A value that a call passes and that may be shared there: the argument
/// and where it is consumed.
struct Consumed<'c> {
    first: Local,
    /// The statement, or the terminator for the number of statements.
    point: usize,
    /// The call's other arguments.
    others: &'c [Local],
    borrowed: bool,
}

/// What the facts of one function need of its MIR.
struct Reader<'f> {
    unit: &'f MirModule,
    f: &'f Function,
    reached: Vec<bool>,
    flow: Flow<'f>,
    defs: BTreeMap<Local, &'f Rvalue>,
    sites: BTreeMap<Local, Span>,
}

impl<'f> Reader<'f> {
    fn new(unit: &'f MirModule, f: &'f Function, types: &'f Types<'f>) -> Self {
        let reached = normally_reachable(f);
        let mut sites = BTreeMap::new();
        for &(local, span) in &f.sites {
            sites.entry(local).or_insert(span);
        }
        Self {
            unit,
            f,
            flow: Flow::of(f, types, &reached),
            reached,
            defs: definitions(f),
            sites,
        }
    }

    /// Whether `id` runs without a panic.
    fn runs(&self, id: BlockId) -> bool {
        self.reached.get(id.index()).copied().unwrap_or(false)
    }

    /// Why a kernel that updates `value` in place copies it instead, with the
    /// place of a later use (D-1418): the rules of the report's kernel
    /// lines, which print only a call with no reason.
    fn copy_reason(
        &self,
        names: &cheby_iface::Interner,
        id: BlockId,
        value: &Consumed<'_>,
    ) -> Result<Option<(CopyReason, Option<PosRef>)>, Ice> {
        let x = value.first;
        if value.borrowed || self.is_borrowed_param(x) {
            return Ok(Some((CopyReason::Borrowed, None)));
        }
        if value.others.contains(&x) {
            return Ok(Some((CopyReason::PassedTwice, None)));
        }
        if self.flow.constants.contains(&x) {
            return Ok(Some((CopyReason::Constant, None)));
        }
        if used_after(self.f, id, value.point, x)? {
            return Ok(Some((
                CopyReason::UsedLater,
                self.next_use(id, value.point, x, Use::Any)?,
            )));
        }
        Ok(match self.flow.held_elsewhere(id, value.point, x)? {
            Held::No => None,
            Held::Constant => Some((CopyReason::Constant, None)),
            Held::By(l) => {
                // A field read of a value leaves the field in it, so that
                // value is the holder to name.
                let l = self.base_of(x)?.unwrap_or(l);
                Some((
                    CopyReason::HeldBy(value_name(self, names, l)?),
                    self.next_use(id, value.point, l, Use::Any)?,
                ))
            }
        })
    }

    /// The named value that `x` is a field of.
    fn base_of(&self, x: Local) -> Result<Option<Local>, Ice> {
        let Some(Rvalue::Field { base, .. }) = self.defs.get(&self.origin(x)) else {
            return Ok(None);
        };
        let base = self.origin(*base);
        Ok(self.f.local(base)?.name.map(|_| base))
    }

    fn is_borrowed_param(&self, x: Local) -> bool {
        self.f
            .params
            .iter()
            .position(|&p| p == x)
            .is_some_and(|n| self.f.borrow.is_borrowed(n))
    }

    /// The position of the first statement or terminator after `at` of
    /// block `id` that uses `x` as `want` says, nearest block first.
    fn next_use(&self, id: BlockId, at: usize, x: Local, want: Use) -> Result<Option<PosRef>, Ice> {
        let mut seen: BTreeSet<BlockId> = BTreeSet::new();
        let mut work: VecDeque<(BlockId, usize)> = VecDeque::new();
        work.push_back((id, at.saturating_add(1)));
        while let Some((b, from)) = work.pop_front() {
            let block = self.f.block(b)?;
            let found = block
                .stmts
                .iter()
                .enumerate()
                .skip(from)
                .find(|(_, stmt)| want.of(stmt, x))
                .map(|(i, _)| i)
                .or_else(|| {
                    (from <= block.stmts.len()
                        && want != Use::Release
                        && block.term.uses().iter().any(|&(l, _)| l == x))
                    .then_some(block.stmts.len())
                });
            if let Some(i) = found {
                return Ok(Some(block.pos.get(i).copied().unwrap_or_default()));
            }
            if from > block.stmts.len() {
                continue;
            }
            for next in block.term.successors() {
                if seen.insert(next) {
                    work.push_back((next, 0));
                }
            }
        }
        Ok(None)
    }

    /// The local that `x` is a move of, through `use` statements.
    fn origin(&self, mut x: Local) -> Local {
        let mut left = self.f.locals.len();
        while let Some(Rvalue::Use(Operand::Local(from))) = self.defs.get(&x)
            && left > 0
        {
            x = *from;
            left = left.saturating_sub(1);
        }
        x
    }

    /// The parameter that `x` holds, by its index.
    fn param_of(&self, x: Local) -> Option<usize> {
        let x = self.origin(x);
        self.f.params.iter().position(|&p| p == x)
    }

    /// D-1419's split of [`ReuseReason::UsedLater`] for the allocation
    /// `sink`, which does not reuse `x`.
    fn used_later(&self, sink: Local, x: Local) -> Result<(AllocOutcome, Option<PosRef>), Ice> {
        let Some((id, at, value)) = self.f.blocks.iter_enumerated().find_map(|(id, block)| {
            let at = block
                .stmts
                .iter()
                .position(|s| matches!(s, Stmt::Assign { dst, .. } if *dst == sink))?;
            match block.stmts.get(at) {
                Some(Stmt::Assign { value, .. }) => Some((id, at, value)),
                _ => None,
            }
        }) else {
            return Ok((AllocOutcome::ReleasedElsewhere, None));
        };
        let same = self.origin(x);
        if value
            .uses()
            .iter()
            .any(|&(l, _)| l == x || self.origin(l) == same)
        {
            return Ok((AllocOutcome::PartOfNew, None));
        }
        if let Some(pos) = self.next_use(id, at, x, Use::Read)? {
            return Ok((AllocOutcome::UsedLater, Some(pos)));
        }
        if let Some(pos) = self.next_use(id, at, x, Use::Release)? {
            return Ok((AllocOutcome::ReleasedElsewhere, Some(pos)));
        }
        for (b, block) in self.f.blocks.iter_enumerated() {
            if !self.runs(b) {
                continue;
            }
            for (i, stmt) in block.stmts.iter().enumerate() {
                let pos = || block.pos.get(i).copied();
                if let Stmt::Assign { value, .. } | Stmt::Eval(value) = stmt
                    && value.uses().contains(&(x, UseKind::Owned))
                {
                    return Ok((AllocOutcome::Moved, pos()));
                }
                if Use::Release.of(stmt, x) {
                    return Ok((AllocOutcome::ReleasedElsewhere, pos()));
                }
            }
        }
        Ok((AllocOutcome::ReleasedElsewhere, None))
    }
}

/// Which uses of a value [`Reader::next_use`] looks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    /// A read or a move, not a count or a release.
    Read,
    /// A release.
    Release,
    /// Either.
    Any,
}

impl Use {
    /// Whether `stmt` uses `x` this way.
    fn of(self, stmt: &Stmt, x: Local) -> bool {
        let released = match stmt {
            Stmt::Drop(l) | Stmt::DropKeep { local: l, .. } => *l == x,
            Stmt::Assign {
                value: Rvalue::DropReuse { local, .. },
                ..
            } => *local == x,
            Stmt::Assign { .. } | Stmt::Eval(_) | Stmt::Dup(_) | Stmt::ClearUnwind => false,
        };
        match self {
            Self::Release => released,
            Self::Read => !released && !matches!(stmt, Stmt::Dup(_)) && mentions(stmt, x),
            Self::Any => released || (!matches!(stmt, Stmt::Dup(_)) && mentions(stmt, x)),
        }
    }
}

/// The parameters that functions update in place (D-1424), by function and
/// parameter index: the kernel, as a program writes it.
type Updates = BTreeMap<(FnKey, usize), String>;

/// The facts that hold over the whole package.
struct Package<'a> {
    front: &'a Frontend,
    types: &'a Types<'a>,
    updates: Updates,
    /// The names of the parameters of the package's functions.
    params: BTreeMap<(FnKey, usize), String>,
    /// The call cycle of each function that is in one.
    cycles: BTreeMap<FnKey, usize>,
}

impl<'a> Package<'a> {
    fn new(front: &'a Frontend, types: &'a Types<'a>, units: &[MirModule]) -> Result<Self, Ice> {
        let mut params = BTreeMap::new();
        for f in units.iter().flat_map(|u| &u.functions) {
            for (n, &p) in f.params.iter().enumerate() {
                if let Some(name) = f.local(p)?.name {
                    params.insert((f.key, n), format!("`{}`", front.globals.names.get(name)));
                }
            }
        }
        Ok(Self {
            front,
            types,
            updates: updates(front, types, units)?,
            params,
            cycles: cycles(units),
        })
    }

    /// The facts of the items of `unit`, whose text is `places`.
    fn module_items(
        &self,
        unit: &MirModule,
        places: &Places<'_>,
        mir: &mut MirText,
    ) -> Result<Vec<ItemFacts>, Ice> {
        let mut items: Vec<Option<ItemFacts>> = places
            .items
            .iter()
            .map(|(name, range)| {
                Some(ItemFacts {
                    name: name.clone(),
                    hash: item_key(places.text, *range)?,
                    recursive: false,
                    facts: Vec::new(),
                    params: Vec::new(),
                    drops: Vec::new(),
                    captures: Vec::new(),
                    mir: None,
                })
            })
            .collect();
        for f in &unit.functions {
            // A generated function (a shim, a constant's initializer) has
            // no text of its own to mark (D-1417).
            if !matches!(
                f.key,
                FnKey::Item(_)
                    | FnKey::Closure { .. }
                    | FnKey::Continuation { .. }
                    | FnKey::ModCons { .. }
            ) || f.span.file != places.file
            {
                continue;
            }
            let Some(index) = places.item_at(f.span.range.start()) else {
                continue;
            };
            let Some((item, (_, range))) = items
                .get_mut(index)
                .and_then(Option::as_mut)
                .zip(places.items.get(index))
            else {
                continue;
            };
            let inside = Inside {
                places,
                range: *range,
            };
            let reader = Reader::new(unit, f, self.types);
            self.function_facts(&reader, &inside, item)?;
            let text = cheby_mir::dump_function(unit, f)?;
            if mir.take(&unit.path, &item.name, &text) {
                item.mir.get_or_insert_default().push_str(&text);
            }
        }
        let mut out: Vec<ItemFacts> = items.into_iter().flatten().collect();
        for item in &mut out {
            // A call modulo cons is lowered twice, in the function and in
            // its clone (D-2248): each place keeps one fact of a kind, the
            // first, which is the worse one.
            item.facts.sort_by(|a, b| {
                (a.range, a.kind.tier(), &a.kind).cmp(&(b.range, b.kind.tier(), &b.kind))
            });
            item.facts
                .dedup_by(|b, a| a.range == b.range && same_group(&a.kind, &b.kind));
            item.drops.sort();
            item.drops.dedup();
            item.captures.sort();
            item.captures.dedup();
        }
        Ok(out)
    }

    /// Adds the facts of one function to its item.
    fn function_facts(
        &self,
        reader: &Reader<'_>,
        inside: &Inside<'_>,
        item: &mut ItemFacts,
    ) -> Result<(), Ice> {
        let (unit, f) = (reader.unit, reader.f);
        let names = &self.front.globals.names;
        for decision in cheby_mir::reuse::decisions(unit, f)? {
            if let Some(fact) = self.allocation(reader, inside, decision)? {
                item.facts.push(fact);
            }
        }
        for (id, block) in f.blocks.iter_enumerated() {
            if !reader.runs(id) {
                continue;
            }
            for (at, stmt) in block.stmts.iter().enumerate() {
                let pos = block.pos.get(at).copied().unwrap_or_default();
                match stmt {
                    Stmt::Assign { dst, value } => {
                        let before = block.stmts.get(..at).unwrap_or_default();
                        if let Some(range) = inside.call(f, reader.sites.get(dst), pos) {
                            if let Some(call) = in_place_call(unit, value, before, at)? {
                                item.facts
                                    .extend(self.update(reader, inside, id, &call, range)?);
                            }
                            if let Rvalue::Call { callee, args } = value {
                                let call = CallSite {
                                    callee,
                                    args,
                                    at,
                                    tail: false,
                                    range,
                                };
                                item.facts.extend(self.call(reader, inside, id, &call)?);
                            }
                        }
                        if let Some(captures) = closure_captures(f, names, value)?
                            && let Some(range) = reader
                                .sites
                                .get(dst)
                                .and_then(|span| inside.range_of(*span))
                        {
                            item.captures.push(CaptureFact {
                                range,
                                names: captures,
                            });
                        }
                        if let Rvalue::DropReuse { local, .. } = value {
                            item.drops.extend(inside.release(f, names, *local, pos)?);
                        }
                    }
                    Stmt::Drop(local) | Stmt::DropKeep { local, .. } => {
                        item.drops.extend(inside.release(f, names, *local, pos)?);
                    }
                    Stmt::Eval(_) | Stmt::Dup(_) | Stmt::ClearUnwind => {}
                }
            }
            if let Terminator::TailCall { callee, args } = &block.term {
                let at = block.stmts.len();
                let pos = block.pos.get(at).copied().unwrap_or_default();
                if let Some(range) = inside.call(f, None, pos) {
                    // A tail call of a kernel's wrapper is judged as any
                    // call of it (D-1418).
                    let value = Rvalue::Call {
                        callee: callee.clone(),
                        args: args.clone(),
                    };
                    if let Some(call) = in_place_call(unit, &value, &block.stmts, at)? {
                        item.facts
                            .extend(self.update(reader, inside, id, &call, range)?);
                    }
                    let call = CallSite {
                        callee,
                        args,
                        at,
                        tail: true,
                        range,
                    };
                    item.facts.extend(self.call(reader, inside, id, &call)?);
                }
            }
        }
        item.recursive |= self.cycles.contains_key(&node(f.key));
        if matches!(f.key, FnKey::Item(_)) {
            for (n, &p) in f.params.iter().enumerate() {
                let decl = f.local(p)?;
                let Some(name) = decl.name.filter(|_| decl.repr == Repr::Value) else {
                    continue;
                };
                item.params.push(ParamFact {
                    name: names.get(name).to_owned(),
                    borrowed: f.borrow.is_borrowed(n),
                    updated_by: self.updates.get(&(f.key, n)).cloned(),
                });
            }
        }
        Ok(())
    }

    /// The fact of one allocation.
    fn allocation(
        &self,
        reader: &Reader<'_>,
        inside: &Inside<'_>,
        decision: ReuseDecision,
    ) -> Result<Option<Fact>, Ice> {
        let Some(range) = reader
            .sites
            .get(&decision.sink)
            .and_then(|span| inside.range_of(*span))
        else {
            return Ok(None);
        };
        let Some(Rvalue::Alloc { layout, .. } | Rvalue::AllocReuse { layout, .. }) =
            reader.defs.get(&decision.sink)
        else {
            return Ok(None);
        };
        let (outcome, place) = match (decision.reason, decision.source) {
            (ReuseReason::Reused, _) => (AllocOutcome::Reused, None),
            (ReuseReason::UsedLater, Some(x)) => reader.used_later(decision.sink, x)?,
            (ReuseReason::UsedLater, None) => (AllocOutcome::ReleasedElsewhere, None),
            (ReuseReason::Borrowed, _) => (AllocOutcome::Borrowed, None),
            (ReuseReason::Constant, _) => (AllocOutcome::Constant, None),
            (ReuseReason::NoCandidate, _) => (AllocOutcome::NoCandidate, None),
        };
        let source = decision
            .source
            .map(|x| value_name(reader, &self.front.globals.names, x))
            .transpose()?;
        Ok(Some(Fact {
            range,
            kind: FactKind::Alloc {
                built: built_value(reader.unit, *layout),
                source,
                outcome,
            },
            place: place.and_then(|pos| inside.place(reader.f, pos)),
        }))
    }

    /// The fact of a call of an in-place kernel.
    fn update(
        &self,
        reader: &Reader<'_>,
        inside: &Inside<'_>,
        id: BlockId,
        call: &InPlaceCall,
        range: TextRange,
    ) -> Result<Option<Fact>, Ice> {
        let names = &self.front.globals.names;
        let value = Consumed {
            first: call.first,
            point: call.point,
            others: &call.others,
            borrowed: call.borrowed,
        };
        let reason = reader.copy_reason(names, id, &value)?;
        // An empty list or text written in the call is a constant too, and
        // updating one is how a value starts: only a constant with a name
        // is worth a word.
        if matches!(reason, Some((CopyReason::Constant, _)))
            && !matches!(
                reader.defs.get(&reader.origin(call.first)),
                Some(Rvalue::LoadConst(_))
            )
        {
            return Ok(None);
        }
        Ok(Some(Fact {
            range,
            kind: FactKind::Update {
                cost: cost_of(&call.name),
                kernel: format!("`{}`", call.name),
                value: value_name(reader, names, call.first)?,
                copies: reason.as_ref().map(|(reason, _)| reason.clone()),
            },
            place: reason
                .and_then(|(_, place)| place)
                .and_then(|pos| inside.place(reader.f, pos)),
        }))
    }

    /// The facts of a call: its place in a call cycle, and the shared
    /// values it passes to parameters that are updated in place.
    fn call(
        &self,
        reader: &Reader<'_>,
        inside: &Inside<'_>,
        id: BlockId,
        call: &CallSite<'_>,
    ) -> Result<Vec<Fact>, Ice> {
        let (unit, f) = (reader.unit, reader.f);
        let names = &self.front.globals.names;
        let mut out = Vec::new();
        let Some(target) = called(reader, call.callee) else {
            return Ok(out);
        };
        let here = self.cycles.get(&node(f.key));
        if here.is_some() && here == self.cycles.get(&node(target)) {
            let tail = match (call.tail, target) {
                // The call that starts the clone returns its value at once.
                (_, FnKey::ModCons { .. }) => TailKind::ModuloCons,
                (true, _) => TailKind::Tail,
                (false, _) => TailKind::NotTail,
            };
            out.push(Fact {
                range: call.range,
                kind: FactKind::Recursion {
                    callee: Self::function_name(unit, inside, target)?,
                    tail,
                },
                place: None,
            });
        }
        let others = |n: usize| -> Vec<Local> {
            call.args
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != n)
                .filter_map(|(_, op)| op.local())
                .collect()
        };
        for (n, arg) in call.args.iter().enumerate() {
            let (Some(kernel), Some(first)) = (self.updates.get(&(target, n)), arg.local()) else {
                continue;
            };
            let others = others(n);
            let value = Consumed {
                first,
                point: call.at,
                others: &others,
                borrowed: call.callee.borrow_mask().is_borrowed(n),
            };
            let Some((copies, place)) = reader.copy_reason(names, id, &value)? else {
                continue;
            };
            if copies == CopyReason::Constant
                && !matches!(
                    reader.defs.get(&reader.origin(first)),
                    Some(Rvalue::LoadConst(_))
                )
            {
                continue;
            }
            out.push(Fact {
                range: call.range,
                kind: FactKind::Pass {
                    function: Self::function_name(unit, inside, target)?,
                    param: self
                        .params
                        .get(&(target, n))
                        .cloned()
                        .unwrap_or_else(|| "its parameter".to_owned()),
                    value: value_name(reader, names, first)?,
                    copies,
                    cost: cost_of(kernel),
                },
                place: place.and_then(|pos| inside.place(f, pos)),
            });
        }
        Ok(out)
    }

    /// The name of the function `key` in backticks: an item's, or a local
    /// function's as the text writes it.
    fn function_name(unit: &MirModule, inside: &Inside<'_>, key: FnKey) -> Result<String, Ice> {
        let local = match key {
            FnKey::Closure { .. } => unit.function(key),
            FnKey::ModCons {
                owner,
                closure: Some(index),
            } => unit.function(FnKey::Closure { owner, index }),
            FnKey::Item(_)
            | FnKey::ValueShim(_)
            | FnKey::ConstInit(_)
            | FnKey::Test(_)
            | FnKey::Entry(_)
            | FnKey::Trampoline(_)
            | FnKey::TupleDictFn { .. }
            | FnKey::DynForward { .. }
            | FnKey::IfaceEntry { .. }
            | FnKey::Continuation { .. }
            | FnKey::ModCons { closure: None, .. }
            | FnKey::Specialized { .. } => None,
        };
        if let Some(f) = local {
            // Its span is the whole `fn name(…) { … }` of the statement.
            let name = f
                .span
                .range
                .slice(inside.places.text)
                .and_then(|text| text.strip_prefix("fn"))
                .and_then(|text| text.split(['(', '<']).next())
                .map_or("it", str::trim);
            return Ok(format!("`{name}`"));
        }
        Ok(match owner(key) {
            Some(def) => format!("`{}`", unit.name(def)?.item),
            None => "the function".to_owned(),
        })
    }
}

/// One call of a function, as a statement or a tail call.
struct CallSite<'c> {
    callee: &'c Callee,
    args: &'c [Operand],
    /// Its statement, or the number of statements for a tail call.
    at: usize,
    tail: bool,
    /// The call expression, relative to the item.
    range: TextRange,
}

/// One item of a module: turns places of the file into places of the item.
struct Inside<'p> {
    places: &'p Places<'p>,
    range: TextRange,
}

impl Inside<'_> {
    /// `at` of the file relative to the item, in normalized text (D-1412).
    fn relative(&self, at: TextSize) -> Option<TextSize> {
        if at < self.range.start() || at > self.range.end() {
            return None;
        }
        let before = TextRange::new(self.range.start(), at).slice(self.places.text)?;
        let removed = before.matches("\r\n").count();
        let len = before.len().checked_sub(removed)?;
        TextSize::try_from(len).ok()
    }

    /// `span` relative to the item, if the item holds it.
    fn range_of(&self, span: Span) -> Option<TextRange> {
        (span.file == self.places.file).then_some(())?;
        Some(TextRange::new(
            self.relative(span.range.start())?,
            self.relative(span.range.end())?,
        ))
    }

    /// The call expression of a call with the site `site`, or without one
    /// the call that starts at `pos`: a call in tail position has no site
    /// (D-852).
    fn call(&self, f: &Function, site: Option<&Span>, pos: PosRef) -> Option<TextRange> {
        if let Some(&span) = site {
            return self.range_of(span);
        }
        let range = self.places.call_at(self.places.offset(f, pos)?)?;
        self.range_of(Span::new(self.places.file, range))
    }

    /// The position `pos` relative to the item. What ends a block with no
    /// value has the position of the block's start (D-1170), and its place
    /// is the closing brace.
    fn place(&self, f: &Function, pos: PosRef) -> Option<TextSize> {
        let start = self.places.offset(f, pos)?;
        let end = self.places.blocks.get(&start).copied();
        self.relative(end.unwrap_or(start))
    }

    /// The release of `local` at `pos`, if the local has a name.
    fn release(
        &self,
        f: &Function,
        names: &cheby_iface::Interner,
        local: Local,
        pos: PosRef,
    ) -> Result<Option<DropFact>, Ice> {
        Ok(f.local(local)?
            .name
            .zip(self.place(f, pos))
            .map(|(name, at)| DropFact {
                at,
                name: names.get(name).to_owned(),
            }))
    }
}

/// How a fact names `local`: as the report does ([`describe`]), through
/// moves, and a field read of a named value as `` `base.field` ``.
fn value_name(
    reader: &Reader<'_>,
    names: &cheby_iface::Interner,
    local: Local,
) -> Result<String, Ice> {
    let (unit, f) = (reader.unit, reader.f);
    if f.local(local)?.name.is_some() {
        return describe(unit, f, &reader.defs, names, local);
    }
    let from = reader.origin(local);
    if f.local(from)?.name.is_none()
        && let Some(Rvalue::Field {
            base,
            field,
            layout,
            ..
        }) = reader.defs.get(&from)
        && let Some(base) = f.local(reader.origin(*base))?.name
        && let Some(field) = unit
            .layout(*layout)
            .zip(usize::try_from(*field).ok())
            .and_then(|(desc, n)| desc.fields.get(n)?.name.as_deref())
    {
        return Ok(format!("`{}.{field}`", names.get(base)));
    }
    describe(unit, f, &reader.defs, names, from)
}

/// Whether two facts at one place say the same thing of two copies of the
/// code, so one is enough.
fn same_group(a: &FactKind, b: &FactKind) -> bool {
    match (a, b) {
        (FactKind::Alloc { built: a, .. }, FactKind::Alloc { built: b, .. })
        | (FactKind::Update { kernel: a, .. }, FactKind::Update { kernel: b, .. })
        | (FactKind::Recursion { callee: a, .. }, FactKind::Recursion { callee: b, .. }) => a == b,
        (
            FactKind::Pass {
                function: a,
                param: a_param,
                ..
            },
            FactKind::Pass {
                function: b,
                param: b_param,
                ..
            },
        ) => a == b && a_param == b_param,
        (
            FactKind::Alloc { .. }
            | FactKind::Update { .. }
            | FactKind::Pass { .. }
            | FactKind::Recursion { .. },
            _,
        ) => false,
    }
}

/// What a copy by the kernel `name`, `string::add`, costs (D-1418).
fn cost_of(name: &str) -> CopyCost {
    if name.starts_with("string::") || name.starts_with("bytes::") {
        CopyCost::Whole
    } else {
        CopyCost::Path
    }
}

/// The names of the values that `value`, the object of a closure, captures;
/// `None` for any other value. Dictionaries have no name and are left out.
fn closure_captures(
    f: &Function,
    names: &cheby_iface::Interner,
    value: &Rvalue,
) -> Result<Option<Vec<String>>, Ice> {
    let Rvalue::Alloc {
        layout: LayoutRef::Closure(_),
        fields,
    } = value
    else {
        return Ok(None);
    };
    if !matches!(
        fields.first(),
        Some(Operand::Const(Const::Code(FnKey::Closure { .. })))
    ) {
        return Ok(None);
    }
    let mut out = Vec::new();
    for op in fields.iter().skip(1) {
        if let Some(local) = op.local()
            && let Some(name) = f.local(local)?.name
        {
            out.push(names.get(name).to_owned());
        }
    }
    Ok(Some(out))
}

/// The item that owns `key`'s code.
const fn owner(key: FnKey) -> Option<DefId> {
    match key {
        FnKey::Item(def)
        | FnKey::ValueShim(def)
        | FnKey::ConstInit(def)
        | FnKey::Test(def)
        | FnKey::Closure { owner: def, .. }
        | FnKey::Continuation { owner: def, .. }
        | FnKey::ModCons { owner: def, .. }
        | FnKey::Specialized { owner: def, .. } => Some(def),
        FnKey::Entry(_)
        | FnKey::Trampoline(_)
        | FnKey::TupleDictFn { .. }
        | FnKey::DynForward { .. }
        | FnKey::IfaceEntry { .. } => None,
    }
}

/// The function that `key` is in the call graph: the rest of a large literal
/// and the clone of a call modulo cons are the function they were split
/// from.
const fn node(key: FnKey) -> FnKey {
    match key {
        FnKey::Continuation { owner, .. } => FnKey::Item(owner),
        FnKey::ModCons { owner, closure } => match closure {
            Some(index) => FnKey::Closure { owner, index },
            None => FnKey::Item(owner),
        },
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
        | FnKey::Specialized { .. } => key,
    }
}

/// The function a call names: an item, code of this unit, or a local
/// function that calls itself through its own value (D-110). A call of any
/// other function value names none.
fn called(reader: &Reader<'_>, callee: &Callee) -> Option<FnKey> {
    match callee {
        Callee::Direct(def) | Callee::Borrowing(def, _) => Some(FnKey::Item(*def)),
        Callee::Code(key) => Some(*key),
        Callee::Indirect(l) => {
            let key = reader.f.key;
            let itself = match key {
                FnKey::Closure { .. } => 0,
                // After the value built so far, and the hole when there is
                // one (D-2248): the first counted parameter but one.
                FnKey::ModCons {
                    closure: Some(_), ..
                } => reader
                    .f
                    .params
                    .iter()
                    .enumerate()
                    .skip(1)
                    .find(|&(_, &p)| reader.f.local(p).is_ok_and(|d| d.repr == Repr::Value))
                    .map(|(n, _)| n)?,
                FnKey::Item(_)
                | FnKey::ValueShim(_)
                | FnKey::ConstInit(_)
                | FnKey::Test(_)
                | FnKey::Entry(_)
                | FnKey::Trampoline(_)
                | FnKey::TupleDictFn { .. }
                | FnKey::DynForward { .. }
                | FnKey::IfaceEntry { .. }
                | FnKey::Continuation { .. }
                | FnKey::Specialized { .. }
                | FnKey::ModCons { closure: None, .. } => return None,
            };
            (reader.param_of(*l) == Some(itself)).then(|| node(key))
        }
    }
}

/// The parameters that the package's functions update in place (D-1424): a
/// least fixed point. A parameter is one when, at its last use, it is the
/// first argument of an in-place kernel, or is passed to a parameter that
/// is one.
fn updates(front: &Frontend, types: &Types<'_>, units: &[MirModule]) -> Result<Updates, Ice> {
    let names = &front.globals.names;
    let mut out = Updates::new();
    // The calls that pass a parameter at its last use: the function and the
    // parameter that get it, with the caller's.
    let mut passes: Vec<((FnKey, usize), (FnKey, usize))> = Vec::new();
    for unit in units {
        for f in &unit.functions {
            let reader = Reader::new(unit, f, types);
            for (id, block) in f.blocks.iter_enumerated() {
                if !reader.runs(id) {
                    continue;
                }
                let tail = match &block.term {
                    Terminator::TailCall { callee, args } => Some(Rvalue::Call {
                        callee: callee.clone(),
                        args: args.clone(),
                    }),
                    Terminator::Return(_)
                    | Terminator::Goto { .. }
                    | Terminator::Branch { .. }
                    | Terminator::Switch { .. }
                    | Terminator::Panic { .. }
                    | Terminator::Unreachable
                    | Terminator::Resume => None,
                };
                let values = block
                    .stmts
                    .iter()
                    .map(|stmt| match stmt {
                        Stmt::Assign { value, .. } | Stmt::Eval(value) => Some(value),
                        Stmt::Dup(_)
                        | Stmt::Drop(_)
                        | Stmt::DropKeep { .. }
                        | Stmt::ClearUnwind => None,
                    })
                    .chain(std::iter::once(tail.as_ref()));
                for (at, value) in values.enumerate() {
                    let Some(value) = value else {
                        continue;
                    };
                    let before = block.stmts.get(..at).unwrap_or_default();
                    if let Some(call) = in_place_call(unit, value, before, at)? {
                        let used = Consumed {
                            first: call.first,
                            point: call.point,
                            others: &call.others,
                            borrowed: call.borrowed,
                        };
                        if let Some(p) = reader.param_of(call.first)
                            && reader.copy_reason(names, id, &used)?.is_none()
                        {
                            out.entry((f.key, p)).or_insert(call.name);
                        }
                        continue;
                    }
                    let Rvalue::Call { callee, args } = value else {
                        continue;
                    };
                    let Some(target) = called(&reader, callee) else {
                        continue;
                    };
                    for (n, arg) in args.iter().enumerate() {
                        let Some(first) = arg.local() else {
                            continue;
                        };
                        let Some(p) = reader.param_of(first) else {
                            continue;
                        };
                        let others: Vec<Local> = args
                            .iter()
                            .enumerate()
                            .filter(|&(i, _)| i != n)
                            .filter_map(|(_, op)| op.local())
                            .collect();
                        let used = Consumed {
                            first,
                            point: at,
                            others: &others,
                            borrowed: callee.borrow_mask().is_borrowed(n),
                        };
                        if reader.copy_reason(names, id, &used)?.is_none() {
                            passes.push(((target, n), (f.key, p)));
                        }
                    }
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for (to, from) in &passes {
            if !out.contains_key(from)
                && let Some(kernel) = out.get(to).cloned()
            {
                out.insert(*from, kernel);
                changed = true;
            }
        }
        if !changed {
            return Ok(out);
        }
    }
}

/// The call cycle of each function of `units` that is in one (D-1423), by a
/// number that two functions share when each can reach the other by calls
/// that name a function.
fn cycles(units: &[MirModule]) -> BTreeMap<FnKey, usize> {
    let mut graph: BTreeMap<FnKey, BTreeSet<FnKey>> = BTreeMap::new();
    for unit in units {
        for f in &unit.functions {
            let from = node(f.key);
            let edges = graph.entry(from).or_default();
            for block in &f.blocks {
                let called = block
                    .stmts
                    .iter()
                    .filter_map(|stmt| match stmt {
                        Stmt::Assign {
                            value: Rvalue::Call { callee, .. },
                            ..
                        }
                        | Stmt::Eval(Rvalue::Call { callee, .. }) => Some(callee),
                        Stmt::Assign { .. }
                        | Stmt::Eval(_)
                        | Stmt::Dup(_)
                        | Stmt::Drop(_)
                        | Stmt::DropKeep { .. }
                        | Stmt::ClearUnwind => None,
                    })
                    .chain(match &block.term {
                        Terminator::TailCall { callee, .. } => Some(callee),
                        Terminator::Return(_)
                        | Terminator::Goto { .. }
                        | Terminator::Branch { .. }
                        | Terminator::Switch { .. }
                        | Terminator::Panic { .. }
                        | Terminator::Unreachable
                        | Terminator::Resume => None,
                    });
                for callee in called {
                    match callee {
                        Callee::Direct(def) | Callee::Borrowing(def, _) => {
                            edges.insert(FnKey::Item(*def));
                        }
                        // The clone of a call modulo cons is the function
                        // itself, so it makes the cycle; the rest of a
                        // large literal is no call of the program.
                        Callee::Code(key @ FnKey::ModCons { .. }) => {
                            edges.insert(node(*key));
                        }
                        Callee::Code(_) => {}
                        // Only a local function's own value names one.
                        Callee::Indirect(l) => {
                            if matches!(f.key, FnKey::Closure { .. })
                                && f.params.first() == Some(&moved_to(f, *l))
                            {
                                edges.insert(from);
                            }
                        }
                    }
                }
            }
        }
    }
    components(&graph)
}

/// The local that `l` is a move of in `f`.
fn moved_to(f: &Function, l: Local) -> Local {
    let defs = definitions(f);
    let mut x = l;
    let mut left = f.locals.len();
    while let Some(Rvalue::Use(Operand::Local(from))) = defs.get(&x)
        && left > 0
    {
        x = *from;
        left = left.saturating_sub(1);
    }
    x
}

/// The strongly connected parts of `graph` that hold a cycle, by number.
/// Kosaraju's algorithm with explicit stacks, since a call chain can be
/// long.
fn components(graph: &BTreeMap<FnKey, BTreeSet<FnKey>>) -> BTreeMap<FnKey, usize> {
    let mut order: Vec<FnKey> = Vec::new();
    let mut seen: BTreeSet<FnKey> = BTreeSet::new();
    for &root in graph.keys() {
        if !seen.insert(root) {
            continue;
        }
        let mut stack = vec![(root, successors(graph, root))];
        while let Some((at, next)) = stack.last_mut() {
            if let Some(to) = next.pop() {
                if graph.contains_key(&to) && seen.insert(to) {
                    stack.push((to, successors(graph, to)));
                }
            } else {
                order.push(*at);
                stack.pop();
            }
        }
    }
    let mut back: BTreeMap<FnKey, Vec<FnKey>> = BTreeMap::new();
    for (&from, to) in graph {
        for &to in to {
            back.entry(to).or_default().push(from);
        }
    }
    let mut out: BTreeMap<FnKey, usize> = BTreeMap::new();
    let mut done: BTreeSet<FnKey> = BTreeSet::new();
    for (number, &root) in order.iter().rev().enumerate() {
        if !done.insert(root) {
            continue;
        }
        let mut members = vec![root];
        let mut work = vec![root];
        while let Some(at) = work.pop() {
            for &from in back.get(&at).into_iter().flatten() {
                if done.insert(from) {
                    members.push(from);
                    work.push(from);
                }
            }
        }
        let cyclic = members.len() > 1 || graph.get(&root).is_some_and(|to| to.contains(&root));
        if cyclic {
            out.extend(members.into_iter().map(|m| (m, number)));
        }
    }
    out
}

/// The functions `at` calls.
fn successors(graph: &BTreeMap<FnKey, BTreeSet<FnKey>>, at: FnKey) -> Vec<FnKey> {
    graph
        .get(&at)
        .map_or_default(|to| to.iter().copied().collect())
}

#[cfg(test)]
#[path = "ownership_tests.rs"]
mod tests;
