//! The interface model of a module (B8): everything dependents may know
//! about it, and nothing about its bodies (D-246).

use std::collections::BTreeSet;

use cheby_diag::Span;
use cheby_package::{Capability, ModulePath, Targets};
use rustc_hash::FxHashMap;

use crate::{
    DefId, DefIndex, DefKind, Generics, Ice, IndexVec, ModuleId, Name, Namespace, PackageId, Ty,
    Vis,
};

/// The signature of an item.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ItemSig {
    Fn(FnSig),
    Type(TypeDef),
    Ctor(CtorSig),
    Alias(AliasDef),
    Const(ConstSig),
    Interface(InterfaceDef),
    InterfaceFn(InterfaceFnSig),
    Test,
    /// The signature had errors (already reported); uses get `Ty::ERROR`.
    /// A warm interface's private items carry it too, with no error behind
    /// it ([`ModuleInterface::is_hidden`]).
    Error,
}

/// A parameter of a function signature.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ParamSig {
    pub name: Name,
    pub ty: Ty,
}

/// A top-level function's signature.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FnSig {
    pub generics: Generics,
    pub params: Box<[ParamSig]>,
    /// `Ty::NIL` when the return type is omitted (D-083).
    pub ret: Ty,
    /// Indexes of the parameters marked by the std-only attribute
    /// `@std_clamped(name, …)`, sorted (D-298, D-303, D-482). Always
    /// empty outside `std`.
    pub clamped: Box<[u32]>,
    /// The constructor named by the std-only attribute
    /// `@std_initializer(constructor)`, a function of the same module. The
    /// function may be mentioned only as the function called in the call
    /// that is a constant's whole initializer, and that call calls the
    /// constructor instead (D-1599, D-482). Always `None` outside `std`.
    pub initializer: Option<Name>,
    /// The constructor named by the std-only attribute
    /// `@std_call_site(constructor)`, a function of the same module. Every
    /// call of the function calls the constructor instead, with the path,
    /// the line and the column of the call site as three more arguments,
    /// and a mention of it as a value is a closure that does so (D-1628,
    /// D-1629, D-1630). Always `None` outside `std`.
    pub call_site: Option<Name>,
    /// `@std_call_site(constructor, counts)`: the function counts toward
    /// satisfying an interface, where it runs itself, and an arithmetic
    /// operator or a negation it implements calls the constructor with the
    /// operator's place (D-2519). Always `false` without
    /// [`Self::call_site`].
    pub call_site_counts: bool,
    /// The native symbol of the function's `@external(native, "symbol")`
    /// when the function is in `std` and carries neither `@std_context`
    /// nor `@blocking`: a caller in any module may call the kernel at the
    /// call site instead of the wrapper (D-455, D-976), and lowering
    /// decides which of these calls it makes directly (`cheby_mir`'s
    /// `lower/external.rs`). Std is keyed by the build ID (D-957), so the
    /// binding changes only with the toolchain. Always `None` outside
    /// `std`: a package's externals keep their wrappers (D-940). `None`
    /// too for a function whose result is checked, which callers call
    /// through the body that checks it (D-2772).
    pub kernel: Option<Box<str>>,
    /// The JS kernel of the function's `@external(js, "file", "name")` when
    /// the function is in `std`: on `js`, a caller in any module calls the
    /// kernel at the call site instead of the wrapper, as it may call
    /// [`FnSig::kernel`] on native. Always `None` outside `std`, whose
    /// wrappers convert what foreign code passes and catch what it throws
    /// (D-2267), and for a function whose result is checked (D-2772).
    pub js_kernel: Option<Box<JsKernel>>,
    /// The capability named by the std-only attribute
    /// `@std_capability("name")`: a name that resolves to the function
    /// needs it in its package, and the function never counts toward an
    /// interface (D-2503, D-2504). In the interface, so that a module that
    /// names the function reads it there (D-246). Always `None` outside
    /// `std`.
    pub capability: Option<Capability>,
    /// The function's contract (§4.2.2): part of its signature, so a
    /// changed clause changes the interface (D-2340). `None` without
    /// clauses.
    pub contract: Option<Box<ContractSig>>,
    /// What the function can reach of foreign code, which the checker
    /// finds from the module's bodies after checking them and the
    /// contracts of dependents read (§11.9, D-2534, D-2780). `None` when
    /// it reaches nothing and calls through nothing it is given, and in an
    /// interface built from signatures alone, before
    /// [`ModuleInterface::set_reach`] records its bodies' facts.
    pub reach: Option<Box<crate::Reach>>,
}

/// A function's contract in its interface (§4.2.2, D-2340, D-2622).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct ContractSig {
    /// The source text of each `requires` clause, in written order.
    pub requires: Box<[Box<str>]>,
    /// The source text of each `ensures` clause, in written order.
    pub ensures: Box<[Box<str>]>,
    /// The source text of the `decreases` clause, which only `cheby
    /// verify` reads (D-2351).
    pub decreases: Option<Box<str>>,
    /// The check of the `requires` clauses, a [`crate::DefKind::Check`]
    /// function of the same module with the function's parameters that
    /// returns `""` when every clause holds and the message of the first
    /// that does not otherwise. A caller calls it before the call (D-2331,
    /// D-2622). `None` without `requires` clauses. For an interface
    /// function, the check `<Interface>$<fn>$requires` of its `requires`
    /// clauses and the refined aliases of its parameters, which panics
    /// itself and which the entries of its function packages call (D-2576,
    /// D-2861).
    pub check: Option<Name>,
    /// An interface function's check `<Interface>$<fn>$ensures` of its
    /// `ensures` clauses and the refined alias of its return type, which
    /// the entries of its function packages call after the type's function
    /// returns (D-2576, D-2861). Always `None` for a function, which checks
    /// its own where it returns.
    pub ensures_check: Option<Name>,
    /// The parameters of an interface function whose written types hold a
    /// function type with a refined alias among its parameter types, each
    /// with its function `<Interface>$<fn>$wrap<i>` of the parameter alone,
    /// which returns it with its function values wrapped. The entries of the
    /// interface's function packages call them between the check of the
    /// arguments and the type's function (D-2903). Empty for a function,
    /// which wraps its own where it is entered (D-2820).
    pub wraps: Box<[(u32, Name)]>,
    /// The function `<Interface>$<fn>$wrap_result` of an interface function's
    /// result, for a return type of that kind (D-2903).
    pub result_wrap: Option<Name>,
}

/// What a function that item collection made for an interface function does
/// (D-2861, D-2903), which its name says after the last `$`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InterfaceCheck {
    /// It checks the `requires` clauses and the refined aliases of the
    /// parameters.
    Requires,
    /// It checks the `ensures` clauses and the refined aliases of the return
    /// type.
    Ensures,
    /// It wraps the function values of this parameter.
    Wrap(u32),
    /// It wraps the function values of the result.
    WrapResult,
}

impl InterfaceCheck {
    /// The end of the name of its function.
    #[must_use]
    pub fn keyword(self) -> String {
        match self {
            Self::Requires => "requires".to_owned(),
            Self::Ensures => "ensures".to_owned(),
            Self::Wrap(param) => format!("wrap{param}"),
            Self::WrapResult => "wrap_result".to_owned(),
        }
    }

    /// What the function `name` does, a [`crate::DefKind::Check`]. `None` for
    /// the check of an invariant or of a refined alias.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        let (_, keyword) = name.rsplit_once('$')?;
        match keyword {
            "requires" => Some(Self::Requires),
            "ensures" => Some(Self::Ensures),
            "wrap_result" => Some(Self::WrapResult),
            _ => keyword.strip_prefix("wrap")?.parse().ok().map(Self::Wrap),
        }
    }

    /// Whether it wraps values, and so checks nothing itself.
    #[must_use]
    pub const fn wraps(self) -> bool {
        matches!(self, Self::Wrap(_) | Self::WrapResult)
    }
}

/// The end of the name of the function `<function>$checked` that item
/// collection makes for a function with a check of its `requires` clauses
/// (D-2952): with the function's own signature, it checks the clauses, panics
/// at the one that fails, and tail-calls the function. The packages of
/// interfaces hold it in the function's place.
pub const CHECKED: &str = "checked";

/// The function that `name`, the name of a [`crate::DefKind::Check`],
/// checks and then calls, when it is one of [`CHECKED`].
#[must_use]
pub fn checked_fn(name: &str) -> Option<&str> {
    name.strip_suffix(CHECKED)?.strip_suffix('$')
}

/// A type's invariant in its interface (§4.3.5, D-2340, D-2622).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct InvariantSig {
    /// The source text of the clause.
    pub text: Box<str>,
    /// The check, a [`crate::DefKind::Check`] function of the same module
    /// that takes a value of the type and returns `""` when the invariant
    /// holds and its message otherwise. Every construction calls it
    /// (D-2335, D-2622).
    pub check: Name,
}

/// A std function's `@external(js, "file", "name")` ([`FnSig::js_kernel`]).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct JsKernel {
    /// The file as it is written, relative to the module's: `./list.mjs`.
    pub file: Box<str>,
    /// The export's name.
    pub name: Box<str>,
    /// Whether the function is `@async`: the kernel may wait.
    pub is_async: bool,
}

/// A type definition.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TypeDef {
    pub generics: Generics,
    pub kind: TypeDefKind,
    /// `pub exposed` (§4.3.4).
    pub exposed: bool,
    /// For builtin types: the standard-library module that re-exports the
    /// type and holds its functions (§8.2, D-353), such as `std::option`.
    pub home: Option<ModulePath>,
    /// The functions given by the std-only attribute
    /// `@std_hooks(equal_fn, hash_fn, debug_fn)` (D-342, D-482). The
    /// front end only stores them.
    pub hooks: Option<TypeHooks>,
    /// The type's invariant (§4.3.5), `None` without one.
    pub invariant: Option<Box<InvariantSig>>,
    /// The check that every construction calls, a [`crate::DefKind::Check`]
    /// function of the same module named `<Type>$invariant`: the refined
    /// aliases of the fields, in the order of the fields, then the
    /// invariant (D-2523, D-2555, D-2719). `None` for a type with neither.
    pub check: Option<Name>,
}

/// The equality, hashing and debug-printing functions of a standard-library
/// type (D-342), named in the type's own module.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TypeHooks {
    pub equal: Name,
    pub hash: Name,
    pub debug: Name,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TypeDefKind {
    /// A type the compiler and runtime implement.
    Builtin(BuiltinType),
    /// A type with constructors, in declaration order.
    Adt { ctors: Box<[DefIndex]> },
    /// `@external` type (§12.5.3).
    External,
}

/// The builtin types that are not ADTs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BuiltinType {
    Int,
    Float,
    String,
    List,
    Never,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    /// `Map<K, V>`, homed in `std::map` (D-481).
    Map,
    /// `Set<T>`, homed in `std::set` (D-481).
    Set,
    /// `Bytes`, homed in `std::bytes` (D-481).
    Bytes,
}

/// A constructor's signature.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CtorSig {
    /// The type it constructs, in the same module.
    pub ty: DefIndex,
    /// Its position among the type's constructors.
    pub tag: u32,
    pub fields: CtorFields,
    /// The fields whose written types hold a function type with a refined
    /// alias among its parameter types, each with what the construction
    /// wraps in it, in field order (D-2525, D-2820). Empty for most
    /// constructors.
    pub wraps: Box<[(u32, crate::Refine)]>,
}

/// A constructor's fields. Field types use the type's `ParamIdx`s.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CtorFields {
    Unit,
    Positional(Box<[Ty]>),
    Named(Box<[(Name, Ty)]>),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AliasDef {
    pub generics: Generics,
    pub target: Ty,
    /// The alias's condition (§4.4.1), which makes it a refined alias:
    /// part of its definition, so a changed condition changes the
    /// interface (D-2528). `None` for an alias without one.
    pub refinement: Option<Box<RefinementSig>>,
    /// The refined aliases that the definition names, directly or through
    /// other aliases, each once, in the order written with an alias's
    /// own before the ones it names. A signature that names this alias
    /// names them too, so each must be as visible as the item (D-2529,
    /// D-2675). Empty for most aliases.
    pub refined: Box<[DefId]>,
    /// Where the refined aliases that the definition names stand in it,
    /// with the alias's type parameters as [`crate::Refine::Param`]
    /// leaves: what a place that writes the alias checks inside the value,
    /// besides the alias's own condition (D-2524, D-2718). `None` when the
    /// definition names no refined alias and no type parameter that a use
    /// could fill with one.
    pub shape: Option<crate::Refine>,
}

/// The condition of a refined alias in its interface (§4.4.1, D-2528,
/// D-2675).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RefinementSig {
    /// The source text of the condition from `where`, each line trimmed
    /// and the lines joined by one space, as a contract's (D-2630).
    pub text: Box<str>,
    /// The check, a [`crate::DefKind::Check`] function of the same module
    /// named `<Alias>$where`, that takes a value of the aliased type and
    /// returns `""` when the condition holds and its message otherwise.
    /// It checks the alias's own condition only: those of the refined
    /// aliases it names have checks of their own (D-2527).
    pub check: Name,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConstSig {
    pub ty: Ty,
}

/// An interface (C8).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InterfaceDef {
    /// Embedded interfaces, in written order.
    pub embeds: Box<[DefId]>,
    /// Its functions, in declaration order.
    pub fns: Box<[DefIndex]>,
}

/// A function of an interface. `Self` is `ParamIdx` 0.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InterfaceFnSig {
    /// The parameters with the names the interface gives them (D-2572).
    /// Satisfaction compares the types only (D-020).
    pub params: Box<[ParamSig]>,
    pub ret: Ty,
    /// The function's contract (§8.1, D-2573): its clauses' texts, which
    /// documentation and hovers show, and the checks that the entries of a
    /// function package call around the type's function (D-2576). `None`
    /// when it has no clause and its signature names no refined alias.
    /// Satisfaction ignores it (D-020).
    pub contract: Option<Box<ContractSig>>,
}

impl InterfaceFnSig {
    /// The parameters' types, in order.
    pub fn param_tys(&self) -> impl ExactSizeIterator<Item = Ty> + '_ {
        self.params.iter().map(|p| p.ty)
    }

    /// Whether `self` and `other` have the same types, whatever their
    /// parameters' names: two interfaces that require one function with
    /// different names require the same function (D-2810).
    #[must_use]
    pub fn same_types(&self, other: &Self) -> bool {
        self.ret == other.ret && self.param_tys().eq(other.param_tys())
    }
}

/// One item of a module's interface.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IfaceItem {
    pub name: Name,
    pub kind: DefKind,
    pub vis: Vis,
    /// A constructor's type, an interface function's interface.
    pub parent: Option<DefIndex>,
    /// The name's span. In memory only, never hashed or serialized. `None`
    /// for builtin items, which have no source.
    pub span: Option<Span>,
    /// The targets the item exists on: its `@target`, narrowed by the
    /// module's `@!target`, and for a function without a body the targets
    /// of its `@external`s (§12.5, §12.6, D-141, D-461). The source of
    /// truth for every item kind. Constructors and interface functions
    /// carry their parent's targets.
    pub targets: Targets,
    /// The message of `@deprecated("…")`, if any (D-200).
    pub deprecated: Option<Box<str>>,
    pub sig: ItemSig,
}

/// A module's interface: every item, the private ones included, with
/// lookups by name.
///
/// Private items are here so the module's own later phases, codegen naming
/// and the REPL can find them, but they are left out of the hash and the
/// encoding ([`crate::hash`]), so editing a private signature never changes
/// dependents' inputs (D-249).
///
/// The item list only grows: the REPL appends a redefinition as a new item
/// and the name maps point to the newest one ([`ModuleInterface::push`]).
/// Do not change `items` directly; the name maps would not follow.
#[derive(Clone, Debug)]
pub struct ModuleInterface {
    pub module: ModuleId,
    pub package: PackageId,
    pub items: IndexVec<DefIndex, IfaceItem>,
    types: FxHashMap<Name, DefIndex>,
    values: FxHashMap<Name, DefIndex>,
    /// The items pushed without their signatures
    /// ([`ModuleInterface::push_hidden`]). In memory only, never hashed or
    /// serialized, like an item's span.
    hidden: BTreeSet<DefIndex>,
    pub hash: Option<crate::InterfaceHash>,
}

impl ModuleInterface {
    /// An interface with no items.
    #[must_use]
    pub fn empty(module: ModuleId, package: PackageId) -> Self {
        Self {
            module,
            package,
            items: IndexVec::new(),
            types: FxHashMap::default(),
            values: FxHashMap::default(),
            hidden: BTreeSet::new(),
            hash: None,
        }
    }

    /// The interface of `module` with these items. When two items share a
    /// name in one namespace (already reported as E0041), the first one
    /// wins, as in name resolution.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if an item's parent is not an earlier item.
    pub fn new(
        module: ModuleId,
        package: PackageId,
        items: IndexVec<DefIndex, IfaceItem>,
    ) -> Result<Self, Ice> {
        let mut iface = Self::empty(module, package);
        for (index, item) in items.iter_enumerated() {
            Self::check_parent(index, item)?;
            if let Some(ns) = item.kind.namespace() {
                iface.map_mut(ns).entry(item.name).or_insert(index);
            }
        }
        iface.items = items;
        Ok(iface)
    }

    /// Appends an item, which becomes the one its name refers to (REPL
    /// redefinitions, D-043). Returns its index.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the item's parent is not an earlier item, or the
    /// module is full.
    pub fn push(&mut self, item: IfaceItem) -> Result<DefIndex, Ice> {
        let index = self
            .items
            .next_index()
            .ok_or_else(|| Ice::new("too many items in one module"))?;
        Self::check_parent(index, &item)?;
        let ns = item.kind.namespace();
        let name = item.name;
        self.items.push(item)?;
        if let Some(ns) = ns {
            self.map_mut(ns).insert(name, index);
        }
        Ok(index)
    }

    /// [`Self::push`] for a private item whose signature no encoding holds:
    /// a warm command adds these to a decoded interface. Its `sig` is
    /// [`ItemSig::Error`] with no error behind it, so a reader the program
    /// did not name it to must ask [`Self::is_hidden`].
    ///
    /// # Errors
    ///
    /// As [`Self::push`].
    pub fn push_hidden(&mut self, item: IfaceItem) -> Result<DefIndex, Ice> {
        let index = self.push(item)?;
        self.hidden.insert(index);
        Ok(index)
    }

    /// Marks item `index` as [`Self::push_hidden`]'s are.
    pub(crate) fn hide(&mut self, index: DefIndex) {
        self.hidden.insert(index);
    }

    /// Whether item `index` came from [`Self::push_hidden`], or is one that
    /// [`crate::decode_placed`] placed without a signature: private, with
    /// no signature to read, and not an item in error.
    #[must_use]
    pub fn is_hidden(&self, index: DefIndex) -> bool {
        self.hidden.contains(&index)
    }

    /// Replaces the signature of item `index`, which keeps its name, kind
    /// and place in the name maps: the REPL gives an entry's body, a `test`
    /// item, its inferred signature `fn() -> (…)` (plan §8.3).
    ///
    /// # Errors
    ///
    /// An [`Ice`] if there is no such item.
    pub fn set_sig(&mut self, index: DefIndex, sig: ItemSig) -> Result<(), Ice> {
        let item = self
            .items
            .get_mut(index)
            .ok_or_else(|| Ice::new("setting the signature of a missing item"))?;
        item.sig = sig;
        Ok(())
    }

    /// Records what the function `index` can reach of foreign code, which
    /// the checker finds from the module's bodies once they are checked
    /// (D-2780). An empty fact is stored as `None`. The caller computes the
    /// interface's hash again.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if there is no such function.
    pub fn set_reach(&mut self, index: DefIndex, reach: crate::Reach) -> Result<(), Ice> {
        let item = self
            .items
            .get_mut(index)
            .ok_or_else(|| Ice::new("setting the reach of a missing item"))?;
        let ItemSig::Fn(sig) = &mut item.sig else {
            return Err(Ice::new(
                "setting the reach of an item that is not a function",
            ));
        };
        sig.reach = (!reach.is_empty()).then(|| Box::new(reach));
        Ok(())
    }

    /// Replaces the span of item `index`: the REPL moves the spans of an
    /// entry it parsed inside a wrapper to the entry's own text.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if there is no such item.
    pub fn set_span(&mut self, index: DefIndex, span: Option<Span>) -> Result<(), Ice> {
        let item = self
            .items
            .get_mut(index)
            .ok_or_else(|| Ice::new("setting the span of a missing item"))?;
        item.span = span;
        Ok(())
    }

    /// Makes `name` in `ns` refer to nothing if it refers to item `index`;
    /// the item itself stays. The REPL retires a function through which a
    /// session type satisfied interfaces once the session's name means
    /// another function (D-610).
    pub fn unbind(&mut self, ns: Namespace, name: Name, index: DefIndex) {
        let map = self.map_mut(ns);
        if map.get(&name) == Some(&index) {
            map.remove(&name);
        }
    }

    fn check_parent(index: DefIndex, item: &IfaceItem) -> Result<(), Ice> {
        match item.parent {
            Some(parent) if parent >= index => {
                Err(Ice::new("an item's parent must come before the item"))
            }
            _ => Ok(()),
        }
    }

    const fn map_mut(&mut self, ns: Namespace) -> &mut FxHashMap<Name, DefIndex> {
        match ns {
            Namespace::Type => &mut self.types,
            Namespace::Value => &mut self.values,
        }
    }

    #[must_use]
    pub fn item(&self, index: DefIndex) -> Option<&IfaceItem> {
        self.items.get(index)
    }

    /// The item named `name` in namespace `ns`, of any visibility.
    #[must_use]
    pub fn lookup(&self, ns: Namespace, name: Name) -> Option<DefIndex> {
        match ns {
            Namespace::Type => self.types.get(&name),
            Namespace::Value => self.values.get(&name),
        }
        .copied()
    }

    /// Whether item `index` is the one its name currently refers to. Items
    /// replaced by a REPL redefinition, and items in no namespace whose
    /// parent was replaced, are stale.
    #[must_use]
    pub fn is_current(&self, index: DefIndex) -> bool {
        let Some(item) = self.items.get(index) else {
            return false;
        };
        match (item.kind.namespace(), item.parent) {
            (Some(ns), _) if item.kind != DefKind::Ctor => {
                self.lookup(ns, item.name) == Some(index)
            }
            (_, Some(parent)) => self.is_current(parent),
            (_, None) => true,
        }
    }

    /// Whether item `index` is visible from another module of package
    /// `from` (§7.3): `pub` always, package-visible if `from` is this
    /// module's package, `priv` never.
    #[must_use]
    pub fn visible_from(&self, index: DefIndex, from: PackageId) -> bool {
        self.items.get(index).is_some_and(|item| match item.vis {
            Vis::Pub => true,
            Vis::Package => from == self.package,
            Vis::Priv => false,
        })
    }
}

/// Every function of interface `iface`: the functions of its embedded
/// interfaces first, in embedding order and depth first, then its own in
/// declaration order, deduplicated by name with the first occurrence kept
/// (§8.3). This order is the dictionary layout everywhere: THIR's
/// `Dict::Impl` and MIR.
///
/// `item` reads an item of any module the caller may read. An interface
/// reached twice (a diamond, or a cycle already reported as E0066) is
/// visited once. An embedded item whose signature is not an interface
/// (an error already reported) contributes nothing.
///
/// # Errors
///
/// An [`Ice`] if `iface` or one of its functions cannot be read, or
/// `iface` is not an interface.
pub fn interface_fns<'a>(
    iface: DefId,
    item: &dyn Fn(DefId) -> Option<&'a IfaceItem>,
) -> Result<Vec<DefId>, Ice> {
    let mut names: Vec<Name> = Vec::new();
    let mut out = declared_interface_fns(iface, item)?;
    out.retain(|&f| {
        let Some(name) = item(f).map(|f| f.name) else {
            return false;
        };
        let first = !names.contains(&name);
        if first {
            names.push(name);
        }
        first
    });
    Ok(out)
}

/// The functions of [`interface_fns`] with those that it leaves out, whose
/// name another embedded interface required first: each has the contract of
/// its own interface (D-3009).
///
/// # Errors
///
/// As [`interface_fns`].
pub fn declared_interface_fns<'a>(
    iface: DefId,
    item: &dyn Fn(DefId) -> Option<&'a IfaceItem>,
) -> Result<Vec<DefId>, Ice> {
    let root = item(iface).ok_or_else(|| Ice::new(format!("interface {iface:?} unreadable")))?;
    if root.kind != DefKind::Interface {
        return Err(Ice::new(format!("{iface:?} is not an interface")));
    }
    let mut out = Vec::new();
    let mut visited: Vec<DefId> = Vec::new();
    collect_interface_fns(iface, item, &mut visited, &mut out)?;
    Ok(out)
}

fn collect_interface_fns<'a>(
    iface: DefId,
    item: &dyn Fn(DefId) -> Option<&'a IfaceItem>,
    visited: &mut Vec<DefId>,
    out: &mut Vec<DefId>,
) -> Result<(), Ice> {
    if visited.contains(&iface) {
        return Ok(());
    }
    visited.push(iface);
    let Some(def) = item(iface) else {
        return Err(Ice::new(format!("interface {iface:?} unreadable")));
    };
    let ItemSig::Interface(def) = &def.sig else {
        return Ok(());
    };
    for &embed in &def.embeds {
        collect_interface_fns(embed, item, visited, out)?;
    }
    for &index in &def.fns {
        let f = DefId::new(iface.module, index);
        if item(f).is_none() {
            return Err(Ice::new(format!("interface function {f:?} unreadable")));
        }
        out.push(f);
    }
    Ok(())
}

/// Whether the structure of a type, its constructors, patterns, fields and
/// record update, is usable from module `from_module` of package
/// `from_package` (§4.3.4, D-048, D-151):
///
/// | Declaration          | Structure usable              |
/// | -------------------- | ----------------------------- |
/// | `priv type T`        | in its own module only        |
/// | `type T`             | in any module of its package  |
/// | `pub type T`         | in any module of its package  |
/// | `pub exposed type T` | everywhere                    |
///
/// `type_item` is the type's item, declared in `type_module` of
/// `type_package`. An item that is not a type definition is treated as not
/// `exposed`.
#[must_use]
pub fn structure_visible(
    type_item: &IfaceItem,
    type_module: ModuleId,
    type_package: PackageId,
    from_module: ModuleId,
    from_package: PackageId,
) -> bool {
    let exposed = matches!(&type_item.sig, ItemSig::Type(def) if def.exposed);
    match type_item.vis {
        Vis::Priv => from_module == type_module,
        Vis::Package => from_package == type_package,
        Vis::Pub => exposed || from_package == type_package,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Globals;

    fn item(
        globals: &Globals,
        name: &str,
        kind: DefKind,
        vis: Vis,
        parent: Option<u32>,
    ) -> IfaceItem {
        IfaceItem {
            name: globals.names.intern(name),
            kind,
            vis,
            parent: parent.map(DefIndex::from_u32),
            span: None,
            targets: Targets::ALL,
            deprecated: None,
            sig: ItemSig::Error,
        }
    }

    fn interface(globals: &Globals, name: &str, embeds: &[DefId], fns: &[u32]) -> IfaceItem {
        IfaceItem {
            sig: ItemSig::Interface(InterfaceDef {
                embeds: embeds.into(),
                fns: fns.iter().copied().map(DefIndex::from_u32).collect(),
            }),
            ..item(globals, name, DefKind::Interface, Vis::Pub, None)
        }
    }

    fn iface_fn(globals: &Globals, name: &str, parent: u32) -> IfaceItem {
        item(globals, name, DefKind::InterfaceFn, Vis::Pub, Some(parent))
    }

    /// A diamond: `Num: Add + Sub`, both embedding `Base`, and `Sub` and
    /// `Num` repeating names.
    #[test]
    fn interface_fns_order_and_deduplication() {
        let g = Globals::new();
        let m = ModuleId::from_u32(2);
        let d = |n: u32| DefId::new(m, DefIndex::from_u32(n));
        let items = IndexVec::from_raw(vec![
            interface(&g, "Base", &[], &[1]),             // 0
            iface_fn(&g, "describe", 0),                  // 1
            interface(&g, "Add", &[d(0)], &[3]),          // 2
            iface_fn(&g, "add", 2),                       // 3
            interface(&g, "Sub", &[d(0)], &[5, 6]),       // 4
            iface_fn(&g, "sub", 4),                       // 5
            iface_fn(&g, "add", 4),                       // 6: same name as Add's
            interface(&g, "Num", &[d(2), d(4)], &[8, 9]), // 7
            iface_fn(&g, "zero_like", 7),                 // 8
            iface_fn(&g, "describe", 7),                  // 9: same name as Base's
            interface(&g, "Loop", &[d(10)], &[]),         // 10: cyclic, already E0066
        ])
        .unwrap();
        let iface = ModuleInterface::new(m, PackageId::LOCAL, items).unwrap();
        let read = |def: DefId| (def.module == m).then(|| iface.item(def.index)).flatten();
        assert_eq!(
            interface_fns(d(7), &read).unwrap(),
            [d(1), d(3), d(5), d(8)]
        );
        assert_eq!(
            declared_interface_fns(d(7), &read).unwrap(),
            [d(1), d(3), d(5), d(6), d(8), d(9)]
        );
        assert_eq!(interface_fns(d(4), &read).unwrap(), [d(1), d(5), d(6)]);
        assert_eq!(interface_fns(d(0), &read).unwrap(), [d(1)]);
        assert_eq!(interface_fns(d(10), &read).unwrap(), []);
        // Not an interface, or not readable.
        assert!(interface_fns(d(1), &read).is_err());
        assert!(
            interface_fns(
                DefId::new(ModuleId::from_u32(9), DefIndex::from_u32(0)),
                &read
            )
            .is_err()
        );
    }

    /// Every row of the table in §4.3.4.
    #[test]
    fn structure_visibility_follows_the_opacity_table() {
        let g = Globals::new();
        let ty = |vis: Vis, exposed: bool| IfaceItem {
            sig: ItemSig::Type(TypeDef {
                generics: Generics::empty(),
                kind: TypeDefKind::Adt {
                    ctors: Box::new([]),
                },
                exposed,
                home: None,
                hooks: None,
                invariant: None,
                check: None,
            }),
            ..item(&g, "T", DefKind::Type, vis, None)
        };
        let home = ModuleId::from_u32(3);
        let sibling = ModuleId::from_u32(4);
        let foreign = ModuleId::from_u32(5);
        let local = PackageId::LOCAL;
        let other = PackageId::STD;
        // (declaration, same module, sibling in the package, other package)
        let rows = [
            (ty(Vis::Priv, false), true, false, false),
            (ty(Vis::Package, false), true, true, false),
            (ty(Vis::Pub, false), true, true, false),
            (ty(Vis::Pub, true), true, true, true),
        ];
        for (item, own, in_package, outside) in rows {
            let vis = (
                item.vis,
                matches!(&item.sig, ItemSig::Type(def) if def.exposed),
            );
            assert_eq!(
                structure_visible(&item, home, local, home, local),
                own,
                "{vis:?}"
            );
            assert_eq!(
                structure_visible(&item, home, local, sibling, local),
                in_package,
                "{vis:?}"
            );
            assert_eq!(
                structure_visible(&item, home, local, foreign, other),
                outside,
                "{vis:?}"
            );
        }
    }

    #[test]
    fn lookups_visibility_and_redefinition() {
        let g = Globals::new();
        let items = IndexVec::from_raw(vec![
            item(&g, "Shape", DefKind::Type, Vis::Pub, None),
            item(&g, "Shape", DefKind::Ctor, Vis::Pub, Some(0)),
            item(&g, "helper", DefKind::Fn, Vis::Priv, None),
            item(&g, "area", DefKind::Fn, Vis::Package, None),
            item(&g, "area", DefKind::Fn, Vis::Pub, None),
        ])
        .unwrap();
        let mut iface =
            ModuleInterface::new(ModuleId::from_u32(3), PackageId::LOCAL, items).unwrap();
        let shape = g.names.intern("Shape");
        let area = g.names.intern("area");
        assert_eq!(
            iface.lookup(Namespace::Type, shape),
            Some(DefIndex::from_u32(0))
        );
        assert_eq!(
            iface.lookup(Namespace::Value, shape),
            Some(DefIndex::from_u32(1))
        );
        // A duplicate (E0041) keeps the first declaration.
        assert_eq!(
            iface.lookup(Namespace::Value, area),
            Some(DefIndex::from_u32(3))
        );
        assert!(iface.visible_from(DefIndex::from_u32(3), PackageId::LOCAL));
        assert!(!iface.visible_from(DefIndex::from_u32(3), PackageId::STD));
        assert!(!iface.visible_from(DefIndex::from_u32(2), PackageId::LOCAL));
        assert!(iface.visible_from(DefIndex::from_u32(0), PackageId::STD));
        // A REPL redefinition appends and takes the name over.
        let new_shape = iface
            .push(item(&g, "Shape", DefKind::Type, Vis::Pub, None))
            .unwrap();
        assert_eq!(new_shape, DefIndex::from_u32(5));
        assert_eq!(iface.lookup(Namespace::Type, shape), Some(new_shape));
        assert!(!iface.is_current(DefIndex::from_u32(0)));
        // The old constructor's type is stale, so the constructor is too.
        assert!(!iface.is_current(DefIndex::from_u32(1)));
        assert!(iface.is_current(new_shape));
        // A parent must come first.
        assert!(
            iface
                .push(item(&g, "X", DefKind::Ctor, Vis::Pub, Some(9)))
                .is_err()
        );
        // Unbinding forgets the name only while it means that item.
        let show = g.names.intern("show");
        let first = iface
            .push(item(&g, "show", DefKind::Fn, Vis::Pub, None))
            .unwrap();
        let second = iface
            .push(item(&g, "show", DefKind::Fn, Vis::Pub, None))
            .unwrap();
        iface.unbind(Namespace::Value, show, first);
        assert_eq!(iface.lookup(Namespace::Value, show), Some(second));
        iface.unbind(Namespace::Value, show, second);
        assert_eq!(iface.lookup(Namespace::Value, show), None);
        assert!(iface.item(second).is_some());
        assert!(!iface.is_current(second));
    }

    /// The REPL gives an entry's body its inferred signature and moves its
    /// spans; the name maps do not change.
    #[test]
    fn signatures_and_spans_can_be_replaced() {
        let g = Globals::new();
        let items = IndexVec::from_raw(vec![
            item(&g, "<repl>", DefKind::Test, Vis::Package, None),
            item(&g, "x", DefKind::Const, Vis::Package, None),
        ])
        .unwrap();
        let mut iface =
            ModuleInterface::new(ModuleId::from_u32(4), PackageId::LOCAL, items).unwrap();
        let body = DefIndex::from_u32(0);
        let sig = ItemSig::Const(ConstSig { ty: Ty::INT });
        iface.set_sig(body, sig.clone()).unwrap();
        assert_eq!(iface.item(body).unwrap().sig, sig);
        let span = Span::new(cheby_diag::FileId::new(2), cheby_diag::TextRange::new(1, 3));
        iface.set_span(DefIndex::from_u32(1), Some(span)).unwrap();
        assert_eq!(iface.item(DefIndex::from_u32(1)).unwrap().span, Some(span));
        assert_eq!(
            iface.lookup(Namespace::Value, g.names.intern("x")),
            Some(DefIndex::from_u32(1))
        );
        assert!(
            iface
                .set_sig(DefIndex::from_u32(7), ItemSig::Error)
                .is_err()
        );
        assert!(iface.set_span(DefIndex::from_u32(7), None).is_err());
    }
}
