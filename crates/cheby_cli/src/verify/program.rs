//! What the prover reads of a checked package (§13.14): every function's
//! checked body by its id, the checks of refined aliases and of
//! constructions, and the names that messages and the solver's symbols use.

use cheby_driver::VerifyInput;
use cheby_iface::{DefId, FnSig, IfaceItem, ItemSig, ModuleId, Ty, TyInterner, TyKind};
use cheby_types::thir::{self, Body, CheckOf, Contract, ExprKind};
use rustc_hash::FxHashMap;

/// The checked package as the prover reads it.
pub(crate) struct Program<'a> {
    pub(crate) input: &'a VerifyInput,
    /// The files of the check, for the source text of conditions.
    sources: &'a cheby_diag::SourceMap,
    /// Every top-level function and check with a body or clauses, by id.
    fns: FxHashMap<DefId, &'a thir::FnDef>,
    /// The check of a function's `requires` clauses, by the function.
    requires: FxHashMap<DefId, &'a thir::FnDef>,
    /// The check of a refined alias's condition, by the alias.
    alias_checks: FxHashMap<DefId, &'a thir::FnDef>,
    /// The check of a type's constructions, by each constructor.
    ctor_checks: FxHashMap<DefId, &'a thir::FnDef>,
}

impl std::fmt::Debug for Program<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program")
            .field("fns", &self.fns.len())
            .finish_non_exhaustive()
    }
}

impl<'a> Program<'a> {
    /// The program of `input`.
    #[must_use]
    pub(crate) fn new(input: &'a VerifyInput, sources: &'a cheby_diag::SourceMap) -> Self {
        let mut program = Self {
            input,
            sources,
            fns: FxHashMap::default(),
            requires: FxHashMap::default(),
            alias_checks: FxHashMap::default(),
            ctor_checks: FxHashMap::default(),
        };
        for (module, _) in input.modules().iter() {
            let Some(bodies) = input.bodies(module) else {
                continue;
            };
            for f in &bodies.fns {
                match &f.check_of {
                    Some(CheckOf::Requires(of)) => {
                        program.requires.insert(*of, f);
                    }
                    Some(CheckOf::Refinement(alias)) => {
                        program.alias_checks.insert(*alias, f);
                    }
                    Some(CheckOf::Invariant(ctors)) => {
                        for ctor in ctors {
                            program.ctor_checks.insert(*ctor, f);
                        }
                    }
                    // Calls through a bound or `dyn` are unknown values, so
                    // nothing looks an interface's checks up (D-2576).
                    // The function of a package has the clauses of its
                    // function's check (D-2952).
                    Some(CheckOf::Interface { .. } | CheckOf::Checked(_)) => {}
                    None => {
                        program.fns.insert(f.def, f);
                    }
                }
            }
        }
        program
    }

    /// The source text of `span`, its lines trimmed and joined by one
    /// space, as a contract's text in an interface is (D-2630).
    #[must_use]
    pub(crate) fn source(&self, span: cheby_diag::Span) -> String {
        let text = self
            .sources
            .file(span.file)
            .and_then(|file| {
                let start = usize::try_from(span.range.start()).unwrap_or(usize::MAX);
                let end = usize::try_from(span.range.end()).unwrap_or(usize::MAX);
                file.text().get(start..end)
            })
            .unwrap_or_default();
        text.lines().map(str::trim).collect::<Vec<_>>().join(" ")
    }

    /// The type interner.
    #[must_use]
    pub(crate) fn types(&self) -> &'a TyInterner {
        &self.input.globals().types
    }

    /// The structure of `ty`.
    #[must_use]
    pub(crate) fn kind(&self, ty: Ty) -> &'static TyKind {
        self.types().kind(ty)
    }

    /// The text of a name.
    #[must_use]
    pub(crate) fn text(&self, name: cheby_iface::Name) -> &'static str {
        self.input.globals().names.get(name)
    }

    /// The interface item `def`.
    #[must_use]
    pub(crate) fn item(&self, def: DefId) -> Option<&'a IfaceItem> {
        self.input
            .interfaces()
            .get(def.module)
            .and_then(|iface| iface.items.get(def.index))
    }

    /// The signature of the function `def`.
    #[must_use]
    pub(crate) fn fn_sig(&self, def: DefId) -> Option<&'a FnSig> {
        match &self.item(def)?.sig {
            ItemSig::Fn(sig) => Some(sig),
            ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        }
    }

    /// The path of `module`, such as `app::billing`; empty for the builtin
    /// module.
    #[must_use]
    pub(crate) fn module_path(&self, module: ModuleId) -> String {
        if module == ModuleId::BUILTIN {
            return String::new();
        }
        self.input
            .modules()
            .get(module)
            .map_or_else(String::new, |info| info.path.to_string())
    }

    /// The name of `def` alone, such as `area`.
    #[must_use]
    pub(crate) fn short_name(&self, def: DefId) -> &'static str {
        self.item(def).map_or("?", |item| self.text(item.name))
    }

    /// The path of `def`, such as `app::geo::area`; a builtin item's
    /// name alone.
    #[must_use]
    pub(crate) fn path(&self, def: DefId) -> String {
        let module = self.module_path(def.module);
        let name = self.short_name(def);
        if module.is_empty() {
            name.to_owned()
        } else {
            format!("{module}::{name}")
        }
    }

    /// The checked top-level function `def`.
    #[must_use]
    pub(crate) fn fn_def(&self, def: DefId) -> Option<&'a thir::FnDef> {
        self.fns.get(&def).copied()
    }

    /// The top-level function `name` of `module`.
    #[must_use]
    pub(crate) fn function(&self, module: ModuleId, name: &str) -> Option<DefId> {
        self.module_fns(module)
            .into_iter()
            .map(|f| f.def)
            .find(|&def| self.short_name(def) == name)
    }

    /// The functions with bodies of `module`, in declaration order.
    #[must_use]
    pub(crate) fn module_fns(&self, module: ModuleId) -> Vec<&'a thir::FnDef> {
        self.input.bodies(module).map_or_else(Vec::new, |bodies| {
            bodies
                .fns
                .iter()
                .filter(|f| f.check_of.is_none() && f.body.is_some())
                .collect()
        })
    }

    /// The checks of `module`'s refined aliases and types, in declaration
    /// order.
    #[must_use]
    pub(crate) fn module_checks(&self, module: ModuleId) -> Vec<&'a thir::FnDef> {
        self.input.bodies(module).map_or_else(Vec::new, |bodies| {
            bodies
                .fns
                .iter()
                .filter(|f| {
                    matches!(
                        f.check_of,
                        Some(CheckOf::Refinement(_) | CheckOf::Invariant(_))
                    )
                })
                .collect()
        })
    }

    /// The body and the contract that hold the `requires` clauses of the
    /// function `def`, with the refined aliases of its parameters: those of an
    /// `@external` function without a check of them are in what lowering does
    /// around the foreign call (D-2899).
    #[must_use]
    pub(crate) fn requires_of(&self, def: DefId) -> Option<(&'a Body, &'a Contract)> {
        let f = self.fn_def(def);
        let from_body = f.and_then(|f| f.body.as_ref()).and_then(contracted);
        from_body
            .or_else(|| {
                self.requires
                    .get(&def)
                    .and_then(|f| f.body.as_ref())
                    .and_then(contracted)
            })
            .or_else(|| {
                f.and_then(|f| f.foreign_checks.as_deref())
                    .and_then(contracted)
            })
    }

    /// The body and the contract that hold the `ensures` clauses of the
    /// function `def`, with the refined alias of its return type.
    #[must_use]
    pub(crate) fn ensures_of(&self, def: DefId) -> Option<(&'a Body, &'a Contract)> {
        let f = self.fn_def(def)?;
        f.body
            .as_ref()
            .and_then(contracted)
            .or_else(|| f.foreign_checks.as_deref().and_then(contracted))
    }

    /// The check of the refined alias `alias`'s condition: its body binds
    /// the value with the clause's pattern.
    #[must_use]
    pub(crate) fn alias_check(&self, alias: DefId) -> Option<(&'a Body, &'a Contract)> {
        self.alias_checks
            .get(&alias)
            .and_then(|f| f.body.as_ref())
            .and_then(contracted)
    }

    /// The function that checks the refined alias `alias`.
    #[must_use]
    pub(crate) fn alias_check_fn(&self, alias: DefId) -> Option<&'a thir::FnDef> {
        self.alias_checks.get(&alias).copied()
    }

    /// The function that checks the constructions of `ctor`'s type.
    #[must_use]
    pub(crate) fn ctor_check_fn(&self, ctor: DefId) -> Option<&'a thir::FnDef> {
        self.ctor_checks.get(&ctor).copied()
    }

    /// The function or the check of a type `def`.
    #[must_use]
    pub(crate) fn any_fn(&self, def: DefId) -> Option<&'a thir::FnDef> {
        self.fn_def(def).or_else(|| {
            let bodies = self.input.bodies(def.module)?;
            bodies.fns.iter().find(|f| f.def == def)
        })
    }

    /// Whether `def` is of the standard library or the language.
    #[must_use]
    pub(crate) fn is_std(&self, def: DefId) -> bool {
        let module = self.module_path(def.module);
        module.is_empty() || module == "std" || module.starts_with("std::")
    }

    /// The check of the constructions of `ctor`'s type: the refined
    /// aliases of the fields and the invariant.
    #[must_use]
    pub(crate) fn ctor_check(&self, ctor: DefId) -> Option<(&'a Body, &'a Contract)> {
        self.ctor_checks
            .get(&ctor)
            .and_then(|f| f.body.as_ref())
            .and_then(contracted)
    }

    /// Whether a call of `def` is a function of its arguments: it reaches no
    /// foreign function that a constant may not use, and calls through
    /// nothing it is given (D-2534, D-2780). Such a function is a
    /// definition in the prover's logic, or an unknown function of its
    /// arguments, and two calls with equal arguments give equal results.
    #[must_use]
    pub(crate) fn is_logical(&self, def: DefId) -> bool {
        let Some(sig) = self.fn_sig(def) else {
            return false;
        };
        cheby_driver::proofs::is_logical(sig)
    }

    /// The constructors of the type `def`, in tag order.
    #[must_use]
    pub(crate) fn ctors(&self, def: DefId) -> Vec<DefId> {
        match self.item(def).map(|item| &item.sig) {
            Some(ItemSig::Type(t)) => match &t.kind {
                cheby_iface::TypeDefKind::Adt { ctors } => ctors
                    .iter()
                    .map(|&index| DefId::new(def.module, index))
                    .collect(),
                cheby_iface::TypeDefKind::Builtin(_) | cheby_iface::TypeDefKind::External => {
                    Vec::new()
                }
            },
            _ => Vec::new(),
        }
    }
}

/// The contract around `body`'s value, if it has one.
fn contracted(body: &Body) -> Option<(&Body, &Contract)> {
    if let ExprKind::Contracted { contract, .. } = &body.exprs.get(body.value)?.kind {
        Some((body, contract))
    } else {
        None
    }
}
