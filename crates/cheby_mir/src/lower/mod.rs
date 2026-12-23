//! THIR to MIR (D2).
//!
//! [`lower_fn`] lowers one item: it reads the item's THIR, the module's
//! own interface and its dependencies' interfaces (D-246), and returns
//! the item's function followed by its closures, with function-local
//! strings. [`lower_items`] lowers the selected items in `DefIndex` order
//! with one [`Pending`] per unit, which collects what the unit needs
//! besides its items (value shims, static objects, trampoline arities),
//! and computes the unit's callee declarations, layouts, foreign layouts
//! and names; [`lower_module`] selects every item. [`lower_tests`] and
//! [`lower_entries`] produce the other two unit kinds.
//!
//! Files (plan §4.2), each owning one part of [`body::BodyCx`]:
//! `body.rs` (state, helpers, statements), `expr.rs` (dispatch, blocks,
//! direct calls), `coerce.rs` (boxing, D6), `scalar.rs` (literals and
//! operators), `panic.rs`, `pat.rs` (patterns), `closure.rs` (closures,
//! function values, shims, trampolines), `data.rs` (constructors,
//! records, fields, tuples), `list.rs`, `interp.rs`, `dict.rs`
//! (dictionaries and `dyn`), `consts.rs`, `external.rs` and `entry.rs`.
//!
//! Every THIR construct lowers (D-554): lowering reports no diagnostics,
//! and its only error is an [`Ice`] for input inconsistent with the
//! interfaces. THIR enums are `#[non_exhaustive]`, so the dispatch keeps a
//! fallback arm, and a kind added to THIR later is an [`Ice`] until it is
//! lowered. E0038 remains only for imports of standard-library modules
//! that are not shipped yet, which the resolver reports (D-480).
//! `cheby run` lowers only the items reachable from its entry
//! ([`crate::reach`], D-510).

mod body;
#[cfg(test)]
mod call_site_tests;
mod checked;
mod closure;
mod coerce;
mod consts;
mod contract;
mod data;
mod dict;
mod entry;
mod equality;
mod expr;
mod external;

pub use external::{CONST_SAFE_MODULES, kernel_called};
mod interp;
#[cfg(test)]
mod interp_tests;
mod intrinsic;
#[cfg(test)]
mod intrinsic_tests;
mod js;
mod list;
mod modcons;
mod panic;
mod pat;
mod proved;
mod rebuild;
mod refine;
mod scalar;
#[cfg(test)]
mod scalar_tests;
mod split;
mod split_fold;
#[cfg(test)]
mod split_tests;
mod upsert;
mod walk;
mod wrap;

use std::collections::{BTreeMap, BTreeSet};

use cheby_diag::{FileId, SourceMap, Span};
use cheby_iface::{DefId, DisplayCx, Generics, Ice, ModuleId, PackageId, Ty, display};
use cheby_package::Target;
use cheby_types::thir::{self, ExprId};

pub use consts::scalar_literal;
pub use entry::{EntryRequest, lower_entries};
pub use intrinsic::{Intrinsic, intrinsic_symbols};
pub use split::{SPLIT_SIZE, STATEMENT_BUDGET, TUPLE_INIT_THRESHOLD};

use crate::abi::abi_sig;
use crate::defs::Defs;
use crate::ir::{
    Callee, CalleeDecl, Const, EntryKind, FnKey, Function, LayoutRef, MirModule, Operand, Rvalue,
    StaticId, StaticObject, Stmt, TagType, Terminator, UnitKind,
};
use crate::layout::{LayoutDesc, ctor_layout, module_layouts, type_layouts};
use crate::positions::{Pos, PosRef, Positions};

/// What lowering reads besides THIR.
#[derive(Clone, Copy, Debug)]
pub struct LowerCx<'a> {
    pub defs: Defs<'a>,
    /// To render locations as `path:line:col` (D-421), so MIR and its dump
    /// are self-contained.
    pub sources: &'a SourceMap,
    /// The target the unit is lowered for: which `@external` replaces a
    /// body (§12.5), and whether code may use what only the native runtime
    /// has, such as an address inside a map.
    pub target: Target,
    /// The pairs of a type and an interface that `cheby verify` proved, whose
    /// packages the unit makes without the checks of the results (D-2990).
    pub pairs: &'a ProvedPairs,
}

/// Pairs of an interface and a type that are proved, for the units of one
/// module: a package of such a pair holds the type's functions without the
/// checks that the proof makes needless (D-2577, D-2992).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProvedPairs {
    all: BTreeSet<(DefId, DefId)>,
    /// Those of std. The proof of one whose functions have bounds, such as the
    /// comparison of a `List<T>`, supposes that the pairs of the bounds' types
    /// are proved too (D-3044).
    of_std: BTreeSet<(DefId, DefId)>,
}

impl ProvedPairs {
    /// No pair, as in a build without `cheby.proofs`.
    pub const NONE: &'static Self = &Self {
        all: BTreeSet::new(),
        of_std: BTreeSet::new(),
    };

    /// The proved pairs of std.
    pub fn of_std(pairs: impl IntoIterator<Item = (DefId, DefId)>) -> Self {
        let all: BTreeSet<(DefId, DefId)> = pairs.into_iter().collect();
        Self {
            of_std: all.clone(),
            all,
        }
    }

    /// Whether the pair of the interface `iface` and the type `ty` is proved.
    #[must_use]
    pub fn holds(&self, iface: DefId, ty: DefId) -> bool {
        self.all.contains(&(iface, ty))
    }

    /// Whether the proved pair of `iface` and `ty` supposes that those of its
    /// functions' bounds are proved.
    pub(crate) fn supposes(&self, iface: DefId, ty: DefId) -> bool {
        self.of_std.contains(&(iface, ty))
    }

    /// Adds the pairs of `others`.
    pub fn add(&mut self, others: &Self) {
        self.all.extend(&others.all);
        self.of_std.extend(&others.of_std);
    }

    /// The pairs, each an interface and a type.
    pub fn iter(&self) -> impl Iterator<Item = (DefId, DefId)> + '_ {
        self.all.iter().copied()
    }
}

impl FromIterator<(DefId, DefId)> for ProvedPairs {
    /// The pairs, each an interface and a type.
    fn from_iter<I: IntoIterator<Item = (DefId, DefId)>>(pairs: I) -> Self {
        Self {
            all: pairs.into_iter().collect(),
            of_std: BTreeSet::new(),
        }
    }
}

impl LowerCx<'_> {
    /// Whether the unit holds the function `def`. On `js` it holds only
    /// what exists there: nothing else can be called. On native it holds
    /// the others too, since a constant's initializer, which runs on the
    /// host, may call them (§12.6, D-512).
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `def` is not readable.
    fn lowers(&self, def: DefId) -> Result<bool, Ice> {
        Ok(match self.target {
            Target::Native => true,
            Target::Js => self.defs.item(def)?.targets.contains(Target::Js),
        })
    }

    /// `path:line:col` of the start of `span`.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the span's file is not in the source map.
    pub fn location(&self, span: Span) -> Result<String, Ice> {
        self.sources
            .location(span)
            .map(|loc| loc.to_string())
            .ok_or_else(|| Ice::new(format!("no source file for span {span:?}")))
    }

    /// `ty` as users write it (D-463), for diagnostics about the module
    /// being lowered.
    #[must_use]
    pub fn show(&self, ty: Ty, generics: Option<&Generics>) -> String {
        display(
            ty,
            &DisplayCx {
                globals: self.defs.globals,
                modules: self.defs.modules,
                own: self.defs.own,
                deps: self.defs.deps,
                generics,
                imports: None,
            },
        )
    }
}

/// What a unit needs besides its items' functions, collected while its
/// items are lowered in `DefIndex` order, so ids and order never depend
/// on scheduling (D-264): closures and local functions, the value shims
/// of top-level functions used as values, static objects and the
/// trampoline arities that kernels calling back into Cheby need.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    /// Functions made while lowering the current item, in creation
    /// order; [`lower_items`] puts them right after the item.
    functions: Vec<Function>,
    /// The next closure index per owner.
    closures: BTreeMap<DefId, u32>,
    /// The next continuation index per owner (D-780).
    continuations: BTreeMap<DefId, u32>,
    /// The key of each closure lowered, by its owner and body, which the
    /// clone of a function with calls modulo cons reuses (D-2248).
    made_closures: BTreeMap<(DefId, ExprId), FnKey>,
    /// The code of each value of a function with `requires` clauses, by owner
    /// and the expression that names the function (D-2950).
    checked_values: BTreeMap<(DefId, ExprId), FnKey>,
    /// The function that walks each named type's shape of refined
    /// aliases, by owner and shape (D-2768).
    walks: BTreeMap<(DefId, cheby_iface::Refine), FnKey>,
    /// The code of each wrapper of a function value, by owner, function
    /// type and the written type it was made for (D-2822).
    wrappers: Vec<(DefId, cheby_iface::Refine, Span, FnKey)>,
    /// The function that builds each named type's shape again with its
    /// function values wrapped, by owner, shape and the written type it was
    /// made for, where a wrapper's failure is located (D-2823, D-2898).
    rebuilds: Vec<(DefId, cheby_iface::Refine, Span, FnKey)>,
    /// Where large literals are cut, when a test asks for another size
    /// than [`split::SPLIT_SIZE`].
    split: Option<usize>,
    /// Top-level functions whose [`FnKey::ValueShim`] the unit defines.
    shims: BTreeSet<DefId>,
    /// The [`FnKey::TupleDictFn`] codes the unit defines, by interface
    /// function and arity (D-167).
    tuple_fns: BTreeSet<(DefId, u32)>,
    /// The [`FnKey::DynForward`] codes the unit defines, by interface
    /// function, the interface of the `dyn` receiver (§8.6) and whether it
    /// is the entry of tail calls (D-2863).
    dyn_forwards: BTreeSet<(DefId, DefId, bool)>,
    /// The [`FnKey::IfaceEntry`] codes the unit defines, by interface
    /// function, whether it is the entry of tail calls, and whether it
    /// leaves out the clauses through `Self` (D-2863, D-2864).
    iface_entries: BTreeSet<(DefId, bool, bool)>,
    /// In [`StaticId`] order.
    statics: Vec<StaticObject>,
    /// Arities of the trampolines the program needs (plan §4.3.4).
    trampolines: BTreeSet<u32>,
    /// Whether the unit's bodies record the source sites of their
    /// allocations and calls ([`Function::sites`]) for `--reuse-report`
    /// (D-717, D-852). Off unless the driver asks, so
    /// a build without the flag keeps no table.
    record_sites: bool,
    /// Whether the unit's bodies record the locations of their calls
    /// ([`Function::call_locs`], D-856; [`Pending::for_module`]).
    call_locs: bool,
    /// Whether the unit is outside package `std`, so its tail calls of the
    /// functions of [`crate::waits::FRAME_KEEPING`] keep their frames
    /// (D-861, D-2076, D-2081; [`Pending::for_module`]).
    outside_std: bool,
    /// The unit's source file when its functions record positions (D-938,
    /// [`Pending::for_module`]); only spans in it get one, since a line
    /// table names one file.
    positions: Option<FileId>,
    /// The module's constants whose initializer is a scalar literal, each
    /// with its value and type, which the module's code reads in place of
    /// their slots (`consts.rs`); empty for a tests unit and in a REPL
    /// session.
    literal_consts: BTreeMap<DefId, (Const, Ty)>,
}

impl Pending {
    /// Whether the unit's bodies record their sites
    /// ([`crate::FunctionBuilder::set_record_sites`]).
    pub(crate) const fn records_sites(&self) -> bool {
        self.record_sites
    }

    /// Whether the unit's bodies record the locations of their calls
    /// ([`crate::FunctionBuilder::set_record_call_locs`], D-856).
    pub(crate) const fn records_call_locs(&self) -> bool {
        self.call_locs
    }

    /// Whether the unit is outside package `std`, so its tail calls of the
    /// functions of [`crate::waits::FRAME_KEEPING`] are compiled as a
    /// call and a return (D-861, D-2076, D-2081).
    pub(crate) const fn outside_std(&self) -> bool {
        self.outside_std
    }

    /// Sets [`Pending::records_call_locs`] and [`Pending::outside_std`]
    /// for the code unit of `module`, or its tests unit (`tests`).
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `module` is unknown.
    fn for_module(mut self, module: ModuleId, tests: bool, cx: &LowerCx<'_>) -> Result<Self, Ice> {
        let info = cx.defs.modules.try_get(module)?;
        self.outside_std = info.package != PackageId::STD;
        // D-938: positions in the module's own file.
        self.positions = info.file;
        // D-870: when std's own tests run (`cargo xtask
        // test-std`), the calls of its test blocks and their closures are
        // located like user code's, so a deadlocking std test names the
        // line of its wait; std's other functions stay std. A user build
        // never lowers std's tests, so this costs nothing there.
        self.call_locs = self.outside_std || tests;
        Ok(self)
    }

    /// The value and type of `def` when it is a constant of the unit's
    /// module whose initializer is a scalar literal.
    pub(crate) fn literal_const(&self, def: DefId) -> Option<(Const, Ty)> {
        self.literal_consts.get(&def).cloned()
    }

    /// Whether the unit's functions record positions (D-938).
    pub(crate) const fn records_positions(&self) -> bool {
        self.positions.is_some()
    }

    /// The position of the start of `span` (D-421: line and column from
    /// 1, the column in code points), if the unit records positions and
    /// `span` lies in its file (D-1170).
    pub(crate) fn position(&self, cx: &LowerCx<'_>, span: Span) -> Option<Pos> {
        let file = self.positions.filter(|&f| f == span.file)?;
        let at = cx.sources.file(file)?.line_col(span.range.start());
        Some(Pos {
            line: at.line,
            column: at.col,
        })
    }

    /// The size at which a literal's piece is cut (D-780).
    pub(crate) fn split_size(&self) -> usize {
        self.split.unwrap_or(SPLIT_SIZE)
    }

    /// Adds a function made while lowering the current item, such as a
    /// closure body.
    pub(crate) fn add_function(&mut self, f: Function) {
        self.functions.push(f);
    }

    /// A new closure key of `owner`, numbered in lowering order.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `owner` has too many closures.
    pub(crate) fn closure_key(&mut self, owner: DefId) -> Result<FnKey, Ice> {
        let next = self.closures.entry(owner).or_insert(0);
        let index = *next;
        *next = next
            .checked_add(1)
            .ok_or_else(|| Ice::new("too many closures"))?;
        Ok(FnKey::Closure { owner, index })
    }

    /// The key of the closure of `owner` whose body is `body`, if it was
    /// lowered (D-2248).
    pub(crate) fn made_closure(&self, owner: DefId, body: ExprId) -> Option<FnKey> {
        self.made_closures.get(&(owner, body)).copied()
    }

    /// The function of `owner` that walks a value of the shape `shape`, if
    /// it was made (D-2768).
    pub(crate) fn walk(&self, owner: DefId, shape: &cheby_iface::Refine) -> Option<FnKey> {
        self.walks.get(&(owner, shape.clone())).copied()
    }

    /// Notes that `key` walks values of `shape` for `owner`.
    pub(crate) fn note_walk(&mut self, owner: DefId, shape: cheby_iface::Refine, key: FnKey) {
        self.walks.insert((owner, shape), key);
    }

    /// The code of the value that checks the clauses of the function that the
    /// expression `name` of `owner` names, if it was made (D-2950).
    pub(crate) fn checked_value(&self, owner: DefId, name: ExprId) -> Option<FnKey> {
        self.checked_values.get(&(owner, name)).copied()
    }

    /// Notes that `key` is the code of [`Self::checked_value`].
    pub(crate) fn note_checked_value(&mut self, owner: DefId, name: ExprId, key: FnKey) {
        self.checked_values.insert((owner, name), key);
    }

    /// The code of the wrappers of `owner` at the function type `shape`
    /// written at `span`, if it was made (D-2822).
    pub(crate) fn wrapper(
        &self,
        owner: DefId,
        shape: &cheby_iface::Refine,
        span: Span,
    ) -> Option<FnKey> {
        self.wrappers
            .iter()
            .find(|(o, s, at, _)| *o == owner && s == shape && *at == span)
            .map(|&(.., key)| key)
    }

    /// Notes that `key` is the code of `owner`'s wrappers at `shape`
    /// written at `span`.
    pub(crate) fn note_wrapper(
        &mut self,
        owner: DefId,
        shape: cheby_iface::Refine,
        span: Span,
        key: FnKey,
    ) {
        self.wrappers.push((owner, shape, span, key));
    }

    /// The function of `owner` that builds a value of `shape` again for the
    /// type written at `span`, if it was made (D-2823).
    pub(crate) fn rebuild(
        &self,
        owner: DefId,
        shape: &cheby_iface::Refine,
        span: Span,
    ) -> Option<FnKey> {
        self.rebuilds
            .iter()
            .find(|(o, s, at, _)| *o == owner && *at == span && s == shape)
            .map(|&(.., key)| key)
    }

    /// How many shapes `owner` has functions that build them again for, for
    /// the type written at `span`.
    pub(crate) fn rebuilds_of(&self, owner: DefId, span: Span) -> usize {
        self.rebuilds
            .iter()
            .filter(|(o, _, at, _)| *o == owner && *at == span)
            .count()
    }

    /// Notes that `key` builds values of `shape` again for `owner` and the
    /// type written at `span`.
    pub(crate) fn note_rebuild(
        &mut self,
        owner: DefId,
        shape: cheby_iface::Refine,
        span: Span,
        key: FnKey,
    ) {
        self.rebuilds.push((owner, shape, span, key));
    }

    /// Notes that the closure of `owner` whose body is `body` has `key`.
    pub(crate) fn note_closure(&mut self, owner: DefId, body: ExprId, key: FnKey) {
        self.made_closures.insert((owner, body), key);
    }

    /// A new continuation key of `owner`, numbered in creation order
    /// (D-780, D-811).
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `owner` has too many continuations.
    pub(crate) fn continuation_key(&mut self, owner: DefId) -> Result<FnKey, Ice> {
        let next = self.continuations.entry(owner).or_insert(0);
        let index = *next;
        *next = next
            .checked_add(1)
            .ok_or_else(|| Ice::new("too many continuations"))?;
        Ok(FnKey::Continuation { owner, index })
    }

    /// Asks for the [`FnKey::ValueShim`] of `def` in this unit (D-453).
    pub(crate) fn request_shim(&mut self, def: DefId) {
        self.shims.insert(def);
    }

    /// Asks for the [`FnKey::TupleDictFn`] of `iface_fn` for tuples of
    /// `arity` elements in this unit (D-167).
    pub(crate) fn request_tuple_fn(&mut self, iface_fn: DefId, arity: u32) {
        self.tuple_fns.insert((iface_fn, arity));
    }

    /// Asks for the [`FnKey::DynForward`] of `iface_fn` for receivers of
    /// type `dyn dyn_iface` in this unit (§8.6), the entry of tail calls
    /// with `tail` (D-2863).
    pub(crate) fn request_dyn_forward(&mut self, iface_fn: DefId, dyn_iface: DefId, tail: bool) {
        self.dyn_forwards.insert((iface_fn, dyn_iface, tail));
    }

    /// Asks for the [`FnKey::IfaceEntry`] of `iface_fn` in this unit
    /// (D-2863).
    pub(crate) fn request_iface_entry(&mut self, iface_fn: DefId, tail: bool, omit: bool) {
        self.iface_entries.insert((iface_fn, tail, omit));
    }

    /// Adds a static object and returns its id (its `id` field is
    /// ignored). A static whose kind, module and name the unit already has
    /// is the same object (names are built from paths and names, D-523),
    /// and its first id is returned.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if a static of the same symbol differs, or there are
    /// too many statics.
    pub(crate) fn add_static(&mut self, mut object: StaticObject) -> Result<StaticId, Ice> {
        if let Some(existing) = self
            .statics
            .iter()
            .find(|s| s.kind == object.kind && s.module == object.module && s.name == object.name)
        {
            let same = existing.layout == object.layout
                && existing.fields == object.fields
                && existing.strings == object.strings;
            return if same {
                Ok(existing.id)
            } else {
                Err(Ice::new(format!(
                    "two different statics named {:?}",
                    object.name
                )))
            };
        }
        let id = StaticId::from_u32(
            u32::try_from(self.statics.len()).map_err(|_| Ice::new("too many statics"))?,
        );
        object.id = id;
        self.statics.push(object);
        Ok(id)
    }

    /// Records that a kernel may call a closure of `arity` arguments back
    /// through a trampoline (plan §4.3.4): the unit then defines
    /// `FnKey::Trampoline(arity)`, which the JIT defines once (D-561).
    pub(crate) fn need_trampoline(&mut self, arity: u32) {
        self.trampolines.insert(arity);
    }

    /// The trampoline arities recorded so far.
    pub(crate) const fn trampolines(&self) -> &BTreeSet<u32> {
        &self.trampolines
    }
}

/// Lowers every function and constant initializer of a module into its
/// code unit. The result has no reference counts yet
/// ([`crate::count_and_check`]).
///
/// # Errors
///
/// An [`Ice`] on input inconsistent with the interfaces.
pub fn lower_module(module: &thir::Module, cx: &LowerCx<'_>) -> Result<MirModule, Ice> {
    lower_items(module, &|_| true, cx)
}

/// Lowers the functions and constant initializers of `module` that
/// `wanted` selects, in `DefIndex` order, with every constructor layout
/// of the module, into its code unit. `cheby run` selects the items
/// reachable from its entry ([`crate::reach`]).
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_items(
    module: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
) -> Result<MirModule, Ice> {
    lower_items_with(module, wanted, cx, Pending::default(), true, false)
}

/// [`lower_items`] with the initializers of the constants on `js` too: the
/// code that a compiler which cannot run native code evaluates its
/// constants with (D-2448). On native it is [`lower_items`].
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_items_with_initializers(
    module: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
) -> Result<MirModule, Ice> {
    lower_items_with(module, wanted, cx, Pending::default(), true, true)
}

/// [`lower_items`] for a REPL session: every constant is read from its
/// slot, a scalar literal of the same module too, since a later entry may
/// redefine the constant in place and earlier code must see the new value
/// (D-043, D-547).
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_items_late_bound(
    module: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
) -> Result<MirModule, Ice> {
    lower_items_with(module, wanted, cx, Pending::default(), false, false)
}

/// [`lower_items`] that, with `record_sites`, records in each body the
/// source span of every local an allocation or a call defines
/// ([`Function::sites`]) for `--reuse-report` (D-717). The span is the
/// one of the innermost expression being lowered when the local is
/// defined. Recording changes no MIR: the sites are a side table that
/// code generation and the dumps never read.
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_items_recording(
    module: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
    record_sites: bool,
) -> Result<MirModule, Ice> {
    let pending = Pending {
        record_sites,
        ..Pending::default()
    };
    lower_items_with(module, wanted, cx, pending, true, false)
}

/// [`lower_items`] with large literals cut at `split` (D-780), or at
/// [`SPLIT_SIZE`] for `None`: for tests.
#[cfg(test)]
pub(crate) fn lower_items_split(
    module: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
    split: Option<usize>,
) -> Result<MirModule, Ice> {
    let pending = Pending {
        split,
        ..Pending::default()
    };
    lower_items_with(module, wanted, cx, pending, true, false)
}

/// [`lower_tests`] with large literals cut at `split`, as
/// [`lower_items_split`].
#[cfg(test)]
pub(crate) fn lower_tests_split(
    module: &thir::Module,
    cx: &LowerCx<'_>,
    split: Option<usize>,
) -> Result<MirModule, Ice> {
    let pending = Pending {
        split,
        ..Pending::default()
    };
    lower_tests_with(module, cx, pending)
}

/// [`lower_items`] with `pending`; with `fold_consts`, the module's scalar
/// literal constants are read as their literals (`consts.rs`).
fn lower_items_with(
    module: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
    pending: Pending,
    fold_consts: bool,
    initializers: bool,
) -> Result<MirModule, Ice> {
    let mut pending = pending.for_module(module.module, false, cx)?;
    if fold_consts {
        pending.literal_consts = consts::literal_consts(module, cx.defs.globals);
    }
    let mut fns: Vec<&thir::FnDef> = Vec::new();
    for f in module.fns.iter().filter(|f| wanted(f.def)) {
        if cx.lowers(f.def)? {
            fns.push(f);
        }
    }
    fns.sort_by_key(|f| f.def);
    let mut consts: Vec<&thir::ConstDef> = match cx.target {
        Target::Native => module.consts.iter().filter(|c| wanted(c.def)).collect(),
        // A compiler that cannot run native code evaluates constants through
        // the JS back end, from their initializers (D-2448).
        Target::Js if initializers => module.consts.iter().filter(|c| wanted(c.def)).collect(),
        // Constants are evaluated on the native host, and the link writes
        // their values, so no initializer reaches `js`.
        Target::Js => Vec::new(),
    };
    consts.sort_by_key(|c| c.def);
    let mut functions = Vec::new();
    // Items in `DefIndex` order: merge functions and constants.
    let mut fi = fns.into_iter().peekable();
    let mut ci = consts.into_iter().peekable();
    loop {
        let take_fn = match (fi.peek(), ci.peek()) {
            (Some(f), Some(c)) => f.def < c.def,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let lowered = if take_fn {
            let Some(f) = fi.next() else { break };
            lower_item(f, cx, &mut pending)?
        } else {
            let Some(c) = ci.next() else { break };
            body::lower_body(
                FnKey::ConstInit(c.def),
                c.span,
                &c.body,
                0,
                cx,
                &mut pending,
            )?
        };
        // Each item is followed by the closures it made.
        functions.push(lowered);
        functions.append(&mut pending.functions);
    }
    let layouts = module_layouts(module.module, &cx.defs)?;
    finish_unit(
        UnitKind::Code(module.module),
        functions,
        layouts,
        pending,
        cx,
    )
}

/// Lowers one module's `test` blocks into its tests unit (D-265).
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_tests(module: &thir::Module, cx: &LowerCx<'_>) -> Result<MirModule, Ice> {
    lower_tests_with(module, cx, Pending::default())
}

/// [`lower_tests`] that records sites as [`lower_items_recording`] does.
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_tests_recording(
    module: &thir::Module,
    cx: &LowerCx<'_>,
    record_sites: bool,
) -> Result<MirModule, Ice> {
    let pending = Pending {
        record_sites,
        ..Pending::default()
    };
    lower_tests_with(module, cx, pending)
}

fn lower_tests_with(
    module: &thir::Module,
    cx: &LowerCx<'_>,
    pending: Pending,
) -> Result<MirModule, Ice> {
    let mut pending = pending.for_module(module.module, true, cx)?;
    let mut tests: Vec<&thir::TestDef> = module.tests.iter().collect();
    tests.sort_by_key(|t| t.def);
    let mut functions = Vec::new();
    for t in tests {
        let lowered = body::lower_body(FnKey::Test(t.def), t.span, &t.body, 0, cx, &mut pending)?;
        functions.push(lowered);
        functions.append(&mut pending.functions);
    }
    finish_unit(
        UnitKind::Tests(module.module),
        functions,
        Vec::new(),
        pending,
        cx,
    )
}

/// Lowers one top-level function: its body, or the Cheby-ABI wrapper of
/// its `@external(native, …)` (D-455), followed by the closures it made.
/// What the function needs at the unit level (value shims, statics,
/// trampolines) is kept only by [`lower_items`].
///
/// # Errors
///
/// As [`lower_module`].
pub fn lower_fn(f: &thir::FnDef, cx: &LowerCx<'_>) -> Result<Vec<Function>, Ice> {
    let mut pending = Pending::default().for_module(f.def.module, false, cx)?;
    let item = lower_item(f, cx, &mut pending)?;
    let mut out = vec![item];
    out.append(&mut pending.functions);
    Ok(out)
}

/// The function of one top-level function; closures go to `pending`.
fn lower_item(f: &thir::FnDef, cx: &LowerCx<'_>, pending: &mut Pending) -> Result<Function, Ice> {
    let f = &*proved::strip(f);
    let sig = cx.defs.fn_sig(f.def)?;
    let dicts = sig
        .generics
        .params
        .iter()
        .map(|p| p.bounds.len())
        .sum::<usize>();
    if cx.target == Target::Js {
        return match (&f.js_external, &f.body) {
            (Some(ext), _) => match f.foreign_checks.as_deref() {
                Some(checks) => {
                    body::lower_checked_external(f, checks, body::Foreign::Js(ext), cx, pending)
                }
                None => js::lower_wrapper(f, ext, sig, cx),
            },
            (None, Some(body)) => {
                body::lower_body(FnKey::Item(f.def), f.span, body, dicts, cx, pending)
            }
            (None, None) => Err(Ice::new(format!(
                "the function {:?} does not exist on `js`",
                f.def
            ))),
        };
    }
    match (&f.native_external, &f.body) {
        // With a body too, the body is for the other targets (D-207, D-510).
        (Some(ext), _) => {
            if ext.context
                && sig.params.iter().any(|p| {
                    matches!(
                        cx.defs.globals.types.kind(p.ty),
                        cheby_iface::TyKind::Fn { .. }
                    )
                })
            {
                // A `@std_context` kernel that takes a function value may
                // start a fiber with it, whose base frame calls it through
                // `cb$tramp$0` (D-692, D-526), so the unit that binds one
                // defines it (D-561), and only such a unit (D-2088). Five
                // kernels match: the spawns of `std::fiber`, and
                // `sys_add_receive` and `sys_add_after` of `std::selector`,
                // which only store their function, so that unit's copy is
                // never called. The other context
                // kernels, such as the prints, take no function value. The
                // runtime takes its trampolines from the entries unit, which
                // defines every arity (D-526, D-1111), so the spawns' unit
                // copy is not called either; dropping the request for them
                // too is left for a later change.
                pending.need_trampoline(0);
            }
            match f.foreign_checks.as_deref() {
                // A std intrinsic has a generated body, which no clause of
                // std checks.
                Some(_) if Intrinsic::from_symbol(&ext.symbol).is_some() => Err(Ice::new(format!(
                    "the result of the std intrinsic `{}` is checked",
                    ext.symbol
                ))),
                Some(checks) => {
                    body::lower_checked_external(f, checks, body::Foreign::Native(ext), cx, pending)
                }
                None => external::lower_wrapper(f, ext, sig, cx),
            }
        }
        (None, Some(body)) => {
            body::lower_body(FnKey::Item(f.def), f.span, body, dicts, cx, pending)
        }
        // Only a JS external: the function does not exist on native
        // (§12.5). Only a constant's initializer can reach it here.
        (None, None) => external::lower_js_only(f, sig, cx),
    }
}

/// What a unit's functions and statics refer to.
#[derive(Default)]
struct Mentions {
    /// [`Callee::Direct`] targets.
    direct: BTreeSet<DefId>,
    /// Every def that needs a name.
    defs: BTreeSet<DefId>,
    /// Constructors whose layouts the code needs: allocated, read, or
    /// used as user static objects.
    ctors: BTreeSet<DefId>,
    /// Types whose tags the code reads.
    tag_types: BTreeSet<DefId>,
}

/// Builds a unit from its items' functions and what they need: the value
/// shims `pending` asks for (by `DefId`, after every item) and its
/// statics, then callee declarations, foreign layouts, names and path.
fn finish_unit(
    unit: UnitKind,
    mut functions: Vec<Function>,
    layouts: Vec<LayoutDesc>,
    mut pending: Pending,
    cx: &LowerCx<'_>,
) -> Result<MirModule, Ice> {
    if !pending.functions.is_empty() {
        return Err(Ice::new("pending functions outside of an item"));
    }
    // The runtime calls a type's `@std_hooks` through their static
    // function values, which the type's own unit defines (D-482), when
    // the hooks are lowered (reachability adds them, D-510).
    for hooks in layouts.iter().filter_map(|l| l.hooks) {
        for def in hooks {
            if functions.iter().any(|f| f.key == FnKey::Item(def)) {
                pending.shims.insert(def);
            }
        }
    }
    for &def in &pending.shims {
        functions.push(closure::value_shim(def, cx)?);
    }
    for &(iface_fn, arity) in &pending.tuple_fns {
        functions.push(dict::tuple_fn(iface_fn, arity, cx)?);
    }
    for &(iface_fn, dyn_iface, tail) in &pending.dyn_forwards {
        functions.push(dict::dyn_forward(iface_fn, dyn_iface, tail, cx)?);
    }
    for &(iface_fn, tail, omit) in &pending.iface_entries {
        functions.push(dict::iface_entry(iface_fn, tail, omit, cx)?);
    }
    if cx.target == Target::Native {
        functions.extend(closure::trampolines(pending.trampolines())?);
    }
    let source = unit_positions(&mut functions, &pending, cx);
    // A lookup taken apart at once needs no `Some`, and field reads move
    // up to the consumption of a sibling projection, so every RC mode and
    // borrowing inference see them there (D-911). Both serve what `js` does
    // not have: the address of a map's value, and reuse of a unique object.
    if cx.target == Target::Native {
        for f in &mut functions {
            crate::lookup::run(f)?;
            crate::hoist::run(f, &|ty| cx.defs.handle_free(ty))?;
        }
    }
    let statics = pending.statics;
    let tables = Tables::of(&functions, &statics, &layouts, &cx.defs)?;
    let path = match unit {
        UnitKind::Code(m) | UnitKind::Tests(m) => cx.defs.modules.try_get(m)?.path.to_string(),
        UnitKind::Entries => String::new(),
    };
    Ok(MirModule {
        unit,
        path: path.into(),
        functions,
        callees: tables.callees,
        layouts,
        externals: match unit {
            UnitKind::Code(module) => crate::layout::module_externals(module, &cx.defs)?,
            UnitKind::Tests(_) | UnitKind::Entries => Vec::new(),
        },
        foreign_layouts: tables.foreign,
        statics,
        names: tables.names,
        source,
    })
}

/// The tables of a unit that its functions, statics and own layouts
/// determine: the declarations of its direct callees, the layouts of the
/// other modules' constructors its code needs, and the name of every def
/// it mentions ([`MirModule::callees`], [`MirModule::foreign_layouts`],
/// [`MirModule::names`]).
struct Tables {
    callees: Vec<CalleeDecl>,
    foreign: Vec<LayoutDesc>,
    names: Vec<crate::ir::DefName>,
}

impl Tables {
    /// The tables of a unit of `functions`, `statics` and `layouts`, read
    /// through `defs`.
    fn of(
        functions: &[Function],
        statics: &[StaticObject],
        layouts: &[LayoutDesc],
        defs: &Defs<'_>,
    ) -> Result<Self, Ice> {
        let mut m = Mentions::default();
        for f in functions {
            collect_defs(f, &mut m);
        }
        for s in statics {
            if let LayoutRef::Ctor(d) = s.layout {
                m.ctors.insert(d);
            }
            for c in &s.fields {
                const_defs(c, &mut m);
            }
        }
        let own: BTreeSet<LayoutRef> = layouts.iter().map(|l| l.layout).collect();
        let mut foreign: Vec<LayoutDesc> = Vec::new();
        for &ctor in &m.ctors {
            if !own.contains(&LayoutRef::Ctor(ctor)) {
                foreign.push(ctor_layout(ctor, defs)?);
            }
        }
        for &ty in &m.tag_types {
            foreign.extend(
                type_layouts(ty, defs)?
                    .into_iter()
                    .filter(|d| !own.contains(&d.layout)),
            );
            m.defs.insert(ty);
        }
        foreign.sort_by_key(|d| d.layout);
        foreign.dedup_by_key(|d| d.layout);
        let mut mentioned = std::mem::take(&mut m.defs);
        for l in layouts.iter().chain(&foreign) {
            if let LayoutRef::Ctor(d) = l.layout {
                mentioned.insert(d);
            }
            if let Some(hooks) = l.hooks {
                mentioned.extend(hooks);
            }
        }
        let direct = m.direct;
        let callees = direct
            .iter()
            .map(|&def| {
                Ok(CalleeDecl {
                    def,
                    sig: abi_sig(defs.fn_sig(def)?, defs.globals),
                })
            })
            .collect::<Result<Vec<_>, Ice>>()?;
        mentioned.extend(direct);
        let names = mentioned
            .into_iter()
            .map(|d| defs.name(d))
            .collect::<Result<Vec<_>, Ice>>()?;
        Ok(Self {
            callees,
            foreign,
            names,
        })
    }
}

/// The layouts of the constructors that `functions` and `statics` allocate,
/// read, use as static objects or read the tags of, and the declarations of
/// the direct callees of `functions`, all-owned as lowering writes them,
/// read through `defs`: what a body from another unit brings into the one
/// it is inlined in.
///
/// # Errors
///
/// An [`Ice`] if `defs` cannot see a def they mention.
pub(crate) fn tables_of(
    functions: &[Function],
    statics: &[StaticObject],
    defs: &Defs<'_>,
) -> Result<(Vec<LayoutDesc>, Vec<CalleeDecl>), Ice> {
    let tables = Tables::of(functions, statics, &[], defs)?;
    Ok((tables.foreign, tables.callees))
}

/// Computes `unit`'s callee declarations, foreign layouts and names again
/// from its functions, statics and own layouts, through `defs`, which must
/// see every def the unit mentions (the whole build's interfaces do): what
/// lowering computes at the end of a unit, after a pass added code to it,
/// such as the release inliner's bodies from other units. The callees'
/// signatures are the lowered ones, all-owned: borrowing is inferred after.
///
/// # Errors
///
/// An [`Ice`] if `defs` cannot see a def the unit mentions.
pub fn refresh_tables(unit: &mut MirModule, defs: &Defs<'_>) -> Result<(), Ice> {
    let tables = Tables::of(&unit.functions, &unit.statics, &unit.layouts, defs)?;
    unit.callees = tables.callees;
    unit.foreign_layouts = tables.foreign;
    unit.names = tables.names;
    Ok(())
}

/// The unit's source path when it records positions (D-938,
/// [`MirModule::source`]), after giving each function lowering generated
/// (a wrapper, a value shim, an intrinsic body) its entry position
/// everywhere when its span lies in the unit's file (D-1170).
fn unit_positions(
    functions: &mut [Function],
    pending: &Pending,
    cx: &LowerCx<'_>,
) -> Option<Box<str>> {
    let file = pending.positions?;
    for f in functions.iter_mut() {
        if f.positions.is_empty()
            && matches!(f.key, FnKey::Item(_) | FnKey::ValueShim(_))
            && let Some(pos) = pending.position(cx, f.span)
        {
            give_entry_position(f, pos);
        }
    }
    cx.sources.file(file).map(|f| Box::<str>::from(f.path()))
}

/// Gives every statement and terminator of `f`, which has no positions,
/// and its entry, the position `pos` (D-938).
fn give_entry_position(f: &mut Function, pos: Pos) {
    let entry = PosRef::from_bits(1);
    f.positions = Positions {
        table: vec![pos],
        entry,
        ..Positions::default()
    };
    for block in &mut f.blocks {
        block.pos = vec![entry; block.stmts.len().saturating_add(1)];
    }
}

/// The direct callees of `f`, and every other def, constructor layout and
/// tag type it mentions.
fn collect_defs(f: &Function, m: &mut Mentions) {
    key_defs(f.key, &mut m.defs);
    // A copied closure is named after the function it came from.
    if let Some((owner, _)) = f.copied_from {
        m.defs.insert(owner);
    }
    let callee = |c: &Callee, m: &mut Mentions| match c {
        // Lowering writes only `Direct`; the inference adds `Borrowing`.
        Callee::Direct(d) | Callee::Borrowing(d, _) => {
            m.direct.insert(*d);
        }
        Callee::Code(key) => key_defs(*key, &mut m.defs),
        Callee::Indirect(_) => {}
    };
    let operand = |op: &Operand, m: &mut Mentions| {
        if let Operand::Const(c) = op {
            const_defs(c, m);
        }
    };
    for block in &f.blocks {
        for stmt in &block.stmts {
            let (Stmt::Assign { value, .. } | Stmt::Eval(value)) = stmt else {
                continue;
            };
            for op in value.operands() {
                operand(&op, m);
            }
            match value {
                Rvalue::Call { callee: c, .. } => callee(c, m),
                Rvalue::Alloc { layout, .. }
                | Rvalue::AllocPlaceholder { layout }
                | Rvalue::InitField { layout, .. }
                | Rvalue::HoleAddr { layout, .. }
                | Rvalue::Field { layout, .. } => {
                    if let LayoutRef::Ctor(d) = layout {
                        m.ctors.insert(*d);
                    }
                }
                Rvalue::LoadConst(d) => {
                    m.defs.insert(*d);
                }
                Rvalue::ReadTag {
                    ty: TagType::Adt(ty),
                    ..
                } => {
                    m.tag_types.insert(*ty);
                }
                // A kind of rvalue added later mentions nothing but its
                // operands unless listed here.
                Rvalue::Use(_)
                | Rvalue::StoreHole { .. }
                | Rvalue::CallForeign { .. }
                | Rvalue::CallJs { .. }
                | Rvalue::CallRuntime { .. }
                | Rvalue::ReadLayout { .. }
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
        match &block.term {
            Terminator::Return(op) => operand(op, m),
            Terminator::TailCall { callee: c, args } => {
                callee(c, m);
                for a in args {
                    operand(a, m);
                }
            }
            Terminator::Goto { args, .. } => args.iter().for_each(|a| operand(a, m)),
            Terminator::Branch { cond, .. } => operand(cond, m),
            Terminator::Switch { on, .. } => operand(on, m),
            Terminator::Panic { message, .. } => {
                if let Some(msg) = message {
                    operand(msg, m);
                }
            }
            Terminator::Unreachable | Terminator::Resume => {}
        }
    }
}

/// What a constant refers to: a user unit constructor's static object
/// needs its layout (D-454); builtin ones are the runtime's.
fn const_defs(c: &Const, m: &mut Mentions) {
    match c {
        Const::StaticCtor(d) => {
            m.defs.insert(*d);
            if d.module != ModuleId::BUILTIN {
                m.ctors.insert(*d);
            }
        }
        Const::FnValue(d) => {
            m.defs.insert(*d);
        }
        Const::Code(key) => key_defs(*key, &mut m.defs),
        Const::Int(_)
        | Const::Float(_)
        | Const::Bool(_)
        | Const::Sized { .. }
        | Const::Str(_)
        | Const::Nil
        | Const::EmptyList
        | Const::Static(_)
        | Const::BuiltinDesc(_)
        | Const::Ctx
        | Const::ErrNil => {}
    }
}

fn key_defs(key: FnKey, out: &mut BTreeSet<DefId>) {
    match key {
        FnKey::Item(d)
        | FnKey::ValueShim(d)
        | FnKey::Closure { owner: d, .. }
        | FnKey::Continuation { owner: d, .. }
        | FnKey::ModCons { owner: d, .. }
        | FnKey::ConstInit(d)
        | FnKey::Test(d)
        | FnKey::TupleDictFn { iface_fn: d, .. }
        | FnKey::Entry(EntryKind::Main(d) | EntryKind::Test(d) | EntryKind::Const(d)) => {
            out.insert(d);
        }
        FnKey::DynForward {
            iface_fn,
            dyn_iface,
            ..
        } => {
            out.insert(iface_fn);
            out.insert(dyn_iface);
        }
        FnKey::IfaceEntry { iface_fn, .. } => {
            out.insert(iface_fn);
        }
        FnKey::Specialized { owner, origin, .. } => {
            out.insert(owner);
            out.insert(origin);
        }
        FnKey::Entry(EntryKind::Repl(_)) | FnKey::Trampoline(_) => {}
    }
}
