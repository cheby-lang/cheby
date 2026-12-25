//! Source positions (D-938): the line and column of the construct each MIR
//! statement and terminator lowers, which code generation turns into
//! Cranelift source locations, code records into rows and `cheby_link`
//! into DWARF line tables.
//!
//! A function keeps the positions it uses in a table ([`Positions`]),
//! deduplicated in first-use order like its strings, and each block one
//! [`PosRef`] per statement and one for its terminator
//! ([`crate::Block::pos`]); the unit names its source file once
//! ([`crate::MirModule::source`]). They are side tables, as the call
//! locations of D-856 are: validation checks their shape, the dumps never
//! print them (D-1171) and code generation only sets
//! source locations from them, so the code and every dump are the same
//! with and without them.
//!
//! Which position (D-1170): lowering gives each statement and
//! terminator the position of the start of the innermost expression being
//! lowered when it is emitted (`BodyCx::expr`): a call's own statement
//! gets the call expression's, after its arguments got theirs; an
//! interpolation's value part and its `show` call and append get the
//! part's; a `case`'s shared tests get the `case`'s, and the code that
//! binds an arm's names the arm's first pattern's. A function's entry
//! (its prologue and stack check) gets its name's position
//! ([`Positions::entry`]), and a function lowering generates (a wrapper,
//! a shim, an intrinsic body) gets its entry position everywhere when its
//! span lies in the unit's file. Statements later passes make carry the
//! position of the statement they belong to: a count before or after a
//! statement or terminator takes its position, a block's leading drops
//! the block's first position, an edge's drops the branch's, and an
//! unwind pad the position of the first site that unwinds to it.
//! Positions are only recorded for spans in the unit's own file, since a
//! line table names one file (D-1172).
//!
//! # Inline scopes (D-2607)
//!
//! Each entry of a function's table also names the inline scope its code
//! belongs to ([`InlineScope`]): the function's own code, or the body of a
//! call that the release inliner replaced ([`crate::inline`]). The scopes
//! live in the function's [`Positions::scopes`], each after the scope it
//! was inlined into, so a chain of scopes is the chain of frames the calls
//! would have made. Since every pass keeps a statement's position with the
//! statement, its scope travels with it, and code generation reads the
//! scope of each call from the call's position, for the call-site map
//! (D-2606). A function without inlined code has no scope, and its table
//! is what it was before scopes. An entry may have a scope and no line
//! ([`Pos::NO_LINE`]): code copied from another file into a function that
//! keeps no positions; [`Positions::get`] gives no position for it, so no
//! line table row names it.

use cheby_iface::Ice;

#[cfg(test)]
use crate::ir::MirModule;
use crate::ir::{Block, Const, Function, Stmt};

/// A position in a source file (D-421): a line and a column counted from
/// 1, the column in Unicode code points.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

impl Pos {
    /// No line (D-2607): an entry that only names an inline scope, which
    /// no line table row shows. Lines count from 1.
    pub const NO_LINE: Self = Self { line: 0, column: 0 };
}

/// An inline scope of a function ([`Positions::scopes`]): 0 for the
/// function's own code, `n` for the scopes' `n`-th entry (D-2607).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct ScopeRef(u32);

impl ScopeRef {
    /// The function's own code.
    pub const OWN: Self = Self(0);

    /// The scope with these bits ([`ScopeRef::bits`]).
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Its bits: 0 for the function's own code, else the scope's number
    /// from 1.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether this is the function's own code.
    #[must_use]
    pub const fn is_own(self) -> bool {
        self.0 == 0
    }

    /// The index into [`Positions::scopes`], `None` for the function's
    /// own code.
    #[must_use]
    pub fn index(self) -> Option<usize> {
        usize::try_from(self.0.checked_sub(1)?).ok()
    }
}

/// A call that the release inliner replaced with its callee's body
/// (D-2606, D-2607): the frame the call would have made, which a backtrace
/// shows all the same.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct InlineScope {
    /// The scope the call was made in: [`ScopeRef::OWN`] for the
    /// function's own code. A parent comes before its child in
    /// [`Positions::scopes`].
    pub parent: ScopeRef,
    /// The inlined function's display name (D-1041), as a backtrace names
    /// its frame: `demo::check`, `std::list::map::{fn#0}`.
    pub name: Box<str>,
    /// The call's location, `path:line:column` (D-856), when the call
    /// recorded one: the position that the line of `parent` shows.
    pub call: Option<Box<str>>,
    /// Whether the call was a tail call, whose callee's frame replaced
    /// its caller's (D-015): the line of `parent` is not shown.
    pub tail: bool,
    /// Whether the inlined function's own calls are located, as code
    /// outside package `std` and std's tests are (D-856, D-870): its line
    /// shows the position of the call it makes.
    pub located: bool,
}

/// A position of a function's table ([`Positions::table`]): 0 for none,
/// `n` for the table's `n`-th entry. Code generation uses its bits as the
/// Cranelift source location, so no table is needed there.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct PosRef(u32);

impl PosRef {
    /// No position.
    pub const NONE: Self = Self(0);

    /// The reference with these bits ([`PosRef::bits`]).
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Its bits: 0 for none, else the table's entry number from 1.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether this is [`PosRef::NONE`].
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// The index into [`Positions::table`], `None` for none.
    fn index(self) -> Option<usize> {
        usize::try_from(self.0.checked_sub(1)?).ok()
    }
}

/// A source binding of a function (D-2646): the local that holds it, the
/// name it binds and its type as users write it (D-463), which full debug
/// info gives a debugger. Lowering records one for each name it binds in a
/// function that keeps positions; a pass that moves a binding into a new
/// local records that local too.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DebugVar {
    /// The local that holds the value.
    pub local: crate::ir::Local,
    /// The name, as written.
    pub name: Box<str>,
    /// The type, as users write it: `Int`, `List<String>`.
    pub ty: Box<str>,
    /// Where the name is in scope.
    pub scope: VarScope,
    /// The value, when it is a constant (D-3227). Constant propagation
    /// ([`crate::const_prop`]) and Cranelift then keep it in no register,
    /// so debug info gives the constant itself. Its string is one of the
    /// function's.
    pub constant: Option<Const>,
}

/// The source text in which a binding is in scope (D-3227): from the end of
/// its `let`, or the start of its arm's pattern, up to the end of the block
/// or the arm around it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VarScope {
    /// The first position in scope.
    pub from: Pos,
    /// The first position after it.
    pub to: Pos,
}

impl VarScope {
    /// The whole function: the scope of a parameter and of a capture.
    pub const WHOLE: Self = Self {
        from: Pos { line: 0, column: 0 },
        to: Pos {
            line: u32::MAX,
            column: u32::MAX,
        },
    };

    /// Whether the code at `pos` sees the binding.
    #[must_use]
    pub fn contains(self, pos: Pos) -> bool {
        self.from <= pos && pos < self.to
    }
}

/// A function's positions (D-938): the table its blocks' [`PosRef`]s
/// index, and the position of its entry.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Positions {
    /// Each position the function uses, once, in first-use order.
    pub table: Vec<Pos>,
    /// The position of the function's entry: its name's, for its
    /// prologue and stack check.
    pub entry: PosRef,
    /// The inline scope of each entry of [`Positions::table`], by index
    /// (D-2607); empty when every entry is the function's own code.
    pub scope_of: Vec<ScopeRef>,
    /// The function's inline scopes (D-2607), each after its parent; empty
    /// for a function without inlined code.
    pub scopes: Vec<InlineScope>,
    /// The source bindings of the function's own code (D-2646), in the
    /// order lowering bound them; empty for generated code. Like the rest
    /// of the table, they change no code.
    pub vars: Vec<DebugVar>,
}

impl Positions {
    /// The position `r` names, `None` for none, one outside the table or
    /// one without a line ([`Pos::NO_LINE`]).
    #[must_use]
    pub fn get(&self, r: PosRef) -> Option<Pos> {
        self.table.get(r.index()?).copied().filter(|p| p.line != 0)
    }

    /// The entry `r` names with its scope, a line or not; `None` for none
    /// or one outside the table.
    #[must_use]
    pub fn entry_at(&self, r: PosRef) -> Option<(Pos, ScopeRef)> {
        let i = r.index()?;
        let pos = self.table.get(i).copied()?;
        Some((pos, self.scope_of.get(i).copied().unwrap_or(ScopeRef::OWN)))
    }

    /// The inline scope of the entry `r` names (D-2607): the function's own
    /// code for none.
    #[must_use]
    pub fn scope(&self, r: PosRef) -> ScopeRef {
        r.index()
            .and_then(|i| self.scope_of.get(i).copied())
            .unwrap_or(ScopeRef::OWN)
    }

    /// The scope `s` names, `None` for the function's own code.
    #[must_use]
    pub fn scope_info(&self, s: ScopeRef) -> Option<&InlineScope> {
        self.scopes.get(s.index()?)
    }

    /// Appends the entry `pos` in `scope`, without looking for an equal
    /// one, and returns its reference.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the table is full.
    pub fn push(&mut self, pos: Pos, scope: ScopeRef) -> Result<PosRef, Ice> {
        let bits = u32::try_from(self.table.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| Ice::new("too many source positions in one function"))?;
        if !scope.is_own() && self.scope_of.len() < self.table.len() {
            self.scope_of.resize(self.table.len(), ScopeRef::OWN);
        }
        self.table.push(pos);
        if !self.scope_of.is_empty() || !scope.is_own() {
            self.scope_of.push(scope);
        }
        Ok(PosRef(bits))
    }

    /// Appends `scope` and returns its reference.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if there are too many scopes.
    pub fn push_scope(&mut self, scope: InlineScope) -> Result<ScopeRef, Ice> {
        let bits = u32::try_from(self.scopes.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| Ice::new("too many inline scopes in one function"))?;
        self.scopes.push(scope);
        Ok(ScopeRef(bits))
    }

    /// Moves every entry to `pos`, or to no line, keeping its scope: the
    /// function's code is copied into another file's unit, whose line
    /// table names one file (D-1172, D-2607).
    pub fn relocate(&mut self, pos: Option<Pos>) {
        let pos = pos.unwrap_or(Pos::NO_LINE);
        self.table.fill(pos);
    }

    /// Whether the function holds no position.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }
}

/// Interning of positions into a function's table, for lowering.
#[derive(Debug, Default)]
pub(crate) struct PosTable {
    table: Vec<Pos>,
    ids: rustc_hash::FxHashMap<Pos, PosRef>,
}

impl PosTable {
    /// The reference of `pos`, added on first use.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the table is full.
    pub(crate) fn intern(&mut self, pos: Pos) -> Result<PosRef, Ice> {
        if let Some(&r) = self.ids.get(&pos) {
            return Ok(r);
        }
        let bits = u32::try_from(self.table.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| Ice::new("too many source positions in one function"))?;
        self.table.push(pos);
        let r = PosRef(bits);
        self.ids.insert(pos, r);
        Ok(r)
    }

    /// The position `r` names.
    pub(crate) fn get(&self, r: PosRef) -> Option<Pos> {
        self.table.get(r.index()?).copied()
    }

    /// The finished table.
    pub(crate) fn finish(self, entry: PosRef) -> Positions {
        Positions {
            table: self.table,
            entry,
            scope_of: Vec::new(),
            scopes: Vec::new(),
            vars: Vec::new(),
        }
    }
}

/// Statements being rebuilt by a pass, with their positions when the
/// block has them ([`Block::pos`]).
#[derive(Debug)]
pub(crate) struct StmtsOut {
    stmts: Vec<Stmt>,
    pos: Vec<PosRef>,
    keep: bool,
}

impl StmtsOut {
    /// An empty list, keeping positions when `keep` (the block had them).
    pub(crate) fn new(keep: bool, capacity: usize) -> Self {
        Self {
            stmts: Vec::with_capacity(capacity),
            pos: if keep {
                Vec::with_capacity(capacity.saturating_add(1))
            } else {
                Vec::new()
            },
            keep,
        }
    }

    /// Appends `stmt` at `pos`.
    pub(crate) fn push(&mut self, stmt: Stmt, pos: PosRef) {
        self.stmts.push(stmt);
        if self.keep {
            self.pos.push(pos);
        }
    }

    /// Appends each of `stmts` at `pos`.
    pub(crate) fn extend(&mut self, stmts: impl IntoIterator<Item = Stmt>, pos: PosRef) {
        for stmt in stmts {
            self.push(stmt, pos);
        }
    }

    /// Moves every statement of `pairs`, each with its position, to the
    /// end, leaving `pairs` empty.
    pub(crate) fn append(&mut self, pairs: &mut Vec<(Stmt, PosRef)>) {
        for (stmt, pos) in pairs.drain(..) {
            self.push(stmt, pos);
        }
    }

    /// The statements and, when kept, their positions followed by the
    /// terminator's `term`, as [`Block::pos`] holds them.
    pub(crate) fn finish(self, term: PosRef) -> (Vec<Stmt>, Vec<PosRef>) {
        let mut pos = self.pos;
        if self.keep {
            pos.push(term);
        }
        (self.stmts, pos)
    }
}

impl Block {
    /// Whether the block keeps positions: [`Block::pos`] then holds one
    /// per statement and one for the terminator.
    #[must_use]
    pub fn has_positions(&self) -> bool {
        !self.pos.is_empty()
    }

    /// The position of statement `i`, or of the terminator when `i` is
    /// the number of statements; none when the block keeps none.
    #[must_use]
    pub fn pos_at(&self, i: usize) -> PosRef {
        self.pos.get(i).copied().unwrap_or(PosRef::NONE)
    }

    /// The position of the terminator.
    #[must_use]
    pub fn term_pos(&self) -> PosRef {
        self.pos_at(self.stmts.len())
    }

    /// The position of the block's first statement, or of its terminator
    /// when it has none: what a drop at the block's start takes.
    #[must_use]
    pub fn first_pos(&self) -> PosRef {
        self.pos_at(0)
    }

    /// Keeps the statements `keep` accepts, with their positions.
    pub fn retain_stmts(&mut self, mut keep: impl FnMut(&Stmt) -> bool) {
        if !self.has_positions() {
            self.stmts.retain(keep);
            return;
        }
        let term = self.term_pos();
        let stmts = std::mem::take(&mut self.stmts);
        let pos = std::mem::take(&mut self.pos);
        let mut out = StmtsOut::new(true, stmts.len());
        for (stmt, p) in stmts.into_iter().zip(pos) {
            if keep(&stmt) {
                out.push(stmt, p);
            }
        }
        (self.stmts, self.pos) = out.finish(term);
    }

    /// Removes statement `i` with its position; `None` if there is none.
    pub fn remove_stmt(&mut self, i: usize) -> Option<Stmt> {
        if i >= self.stmts.len() {
            return None;
        }
        if self.has_positions() && i < self.pos.len() {
            self.pos.remove(i);
        }
        Some(self.stmts.remove(i))
    }

    /// Inserts `stmts` before statement `at` (at the end when `at` is the
    /// number of statements), each at `pos`.
    pub fn insert_stmts(&mut self, at: usize, stmts: impl IntoIterator<Item = Stmt>, pos: PosRef) {
        let at = at.min(self.stmts.len());
        let new: Vec<Stmt> = stmts.into_iter().collect();
        if self.has_positions() {
            let at_pos = at.min(self.pos.len());
            self.pos
                .splice(at_pos..at_pos, std::iter::repeat_n(pos, new.len()));
        }
        self.stmts.splice(at..at, new);
    }

    /// Replaces the statements and their positions with `stmts` and
    /// `pos`, as [`StmtsOut::finish`] gives them.
    pub(crate) fn set_stmts(&mut self, (stmts, pos): (Vec<Stmt>, Vec<PosRef>)) {
        self.stmts = stmts;
        self.pos = pos;
    }
}

/// Drops every position of `module`: its source, each function's table
/// and each block's list.
#[cfg(test)]
pub fn clear(module: &mut MirModule) {
    module.source = None;
    for f in &mut module.functions {
        clear_function(f);
    }
}

/// Drops every position of `f`.
pub fn clear_function(f: &mut Function) {
    f.positions = Positions::default();
    for block in &mut f.blocks {
        block.pos = Vec::new();
    }
}

/// Checks the shape of `f`'s positions: each block keeps none or one per
/// statement and one for its terminator, every reference, the entry's
/// included, names an entry of the function's table, every entry's scope
/// is one of the function's, and every scope comes after its parent
/// (D-2607).
///
/// # Errors
///
/// A message naming the first block that breaks the shape.
pub(crate) fn check(f: &Function) -> Result<(), String> {
    let len = f.positions.table.len();
    let in_table = |r: PosRef| r.index().is_none_or(|i| i < len);
    if !in_table(f.positions.entry) {
        return Err("the entry position is outside the function's table".into());
    }
    let scopes = &f.positions.scopes;
    if !f.positions.scope_of.is_empty() && f.positions.scope_of.len() != len {
        return Err(format!(
            "{} scopes for {len} positions",
            f.positions.scope_of.len()
        ));
    }
    if let Some(bad) = f
        .positions
        .scope_of
        .iter()
        .find(|s| s.index().is_some_and(|i| i >= scopes.len()))
    {
        return Err(format!(
            "a position in scope {} of {}",
            bad.bits(),
            scopes.len()
        ));
    }
    for (i, scope) in scopes.iter().enumerate() {
        if scope.parent.index().is_some_and(|p| p >= i) {
            return Err(format!(
                "scope {} comes before its parent",
                i.saturating_add(1)
            ));
        }
    }
    for (id, block) in f.blocks.iter_enumerated() {
        if block.pos.is_empty() {
            continue;
        }
        if block.pos.len() != block.stmts.len().saturating_add(1) {
            return Err(format!(
                "{id:?} has {} positions for {} statements and a terminator",
                block.pos.len(),
                block.stmts.len()
            ));
        }
        if let Some(bad) = block.pos.iter().find(|&&r| !in_table(r)) {
            return Err(format!(
                "{id:?} has the position {} outside the function's table of {len}",
                bad.bits()
            ));
        }
    }
    Ok(())
}
