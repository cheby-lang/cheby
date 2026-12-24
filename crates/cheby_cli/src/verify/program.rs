//! What the prover reads of a checked package (§13.14): every function's
//! checked body by its id, the checks of refined aliases and of
//! constructions, and the names that messages and the solver's symbols use.

use cheby_driver::VerifyInput;
use cheby_iface::{
    DefId, DefKind, FnSig, IfaceItem, InterfaceCheck, InterfaceFnSig, ItemSig, ModuleId, PackageId,
    Ty, TyInterner, TyKind, declared_interface_fns,
};
use cheby_types::checks::hands_on_self;
use cheby_types::thir::{self, Body, Callee, CheckOf, Contract, Dict, ExprKind};
use rustc_hash::{FxHashMap, FxHashSet};

use super::growing::growing;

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
    /// The checks of the `requires` clauses of an interface's function and of
    /// its `ensures` clauses, by the function (D-2576).
    iface_requires: FxHashMap<DefId, &'a thir::FnDef>,
    iface_ensures: FxHashMap<DefId, &'a thir::FnDef>,
    /// The types that grow as they unfold (D-3094).
    growing: FxHashSet<DefId>,
    /// Whether a foreign function outside std has type parameters, so that it
    /// may give a value back that another call of it got (D-3093).
    keeps_values: bool,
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
            iface_requires: FxHashMap::default(),
            iface_ensures: FxHashMap::default(),
            growing: FxHashSet::default(),
            keeps_values: false,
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
                    Some(CheckOf::Interface { iface_fn, check }) => match check {
                        InterfaceCheck::Requires => {
                            program.iface_requires.insert(*iface_fn, f);
                        }
                        InterfaceCheck::Ensures => {
                            program.iface_ensures.insert(*iface_fn, f);
                        }
                        // What wraps function values is never proved
                        // (D-2904).
                        InterfaceCheck::Wrap(_) | InterfaceCheck::WrapResult => {}
                    },
                    // The function of a package has the clauses of its
                    // function's check (D-2952).
                    Some(CheckOf::Checked(_)) => {}
                    None => {
                        program.fns.insert(f.def, f);
                    }
                }
            }
        }
        program.growing = growing(&program);
        // The order cannot show: one is enough.
        program.keeps_values = program.fns.values().any(|f| {
            let foreign = f.native_external.is_some() || f.js_external.is_some();
            let sig = program
                .fn_sig(f.def)
                .filter(|_| foreign && !program.is_std(f.def));
            sig.is_some_and(|sig| !sig.generics.params.is_empty())
        });
        program
    }

    /// Whether the program is std itself, checked whole, whose pairs a run of
    /// `cheby verify --std` proves (D-3043).
    #[must_use]
    pub(crate) fn is_whole_std(&self) -> bool {
        self.input.std_sources().is_some()
    }

    /// Whether std's own proof file has the pair of `iface` and `ty`: `None` for
    /// a pair that the run proves itself, which is each one of a run over std.
    #[must_use]
    pub(crate) fn std_pair(&self, iface: DefId, ty: DefId) -> Option<bool> {
        if self.is_whole_std() {
            return None;
        }
        self.input.std_pair(iface, ty)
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

    /// The program with `f` in the place of the function that has its id.
    #[must_use]
    pub(crate) fn with<'b>(&'b self, f: &'b thir::FnDef) -> Program<'b>
    where
        'a: 'b,
    {
        let mut fns: FxHashMap<DefId, &'b thir::FnDef> = self.fns.clone();
        fns.insert(f.def, f);
        Program {
            input: self.input,
            sources: self.sources,
            fns,
            requires: self.requires.clone(),
            alias_checks: self.alias_checks.clone(),
            ctor_checks: self.ctor_checks.clone(),
            iface_requires: self.iface_requires.clone(),
            iface_ensures: self.iface_ensures.clone(),
            growing: self.growing.clone(),
            keeps_values: self.keeps_values,
        }
    }

    /// The text of `file`.
    #[must_use]
    pub(crate) fn file_text(&self, file: cheby_diag::FileId) -> Option<&'a str> {
        self.sources.file(file).map(cheby_diag::SourceFile::text)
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

    /// The signature of the interface's function `def`.
    #[must_use]
    pub(crate) fn iface_fn_sig(&self, def: DefId) -> Option<&'a InterfaceFnSig> {
        if let ItemSig::InterfaceFn(sig) = &self.item(def)?.sig {
            Some(sig)
        } else {
            None
        }
    }

    /// The body and the contract that hold the `requires` clauses of the
    /// interface's function `def` with the refined aliases of its parameters.
    /// The body's parameters are the function's, then one that says whether to
    /// leave out the clauses through `Self`.
    #[must_use]
    pub(crate) fn iface_requires_of(&self, def: DefId) -> Option<(&'a Body, &'a Contract)> {
        let f = self.iface_requires.get(&def)?;
        f.body.as_ref().and_then(contracted)
    }

    /// The same for the `ensures` clauses and the refined alias of the return
    /// type: after the function's parameters comes the result.
    #[must_use]
    pub(crate) fn iface_ensures_of(&self, def: DefId) -> Option<(&'a Body, &'a Contract)> {
        let f = self.iface_ensures.get(&def)?;
        f.body.as_ref().and_then(contracted)
    }

    /// Whether a function package wraps function values at a call of the
    /// interface's function `def` (D-2903).
    #[must_use]
    pub(crate) fn iface_wraps(&self, def: DefId) -> bool {
        self.iface_fn_sig(def)
            .and_then(|sig| sig.contract.as_deref())
            .is_some_and(|c| !c.wraps.is_empty() || c.result_wrap.is_some())
    }

    /// Whether the build checks something at each call of `def`: its `requires`
    /// clauses, a refined alias of a parameter, or what a parameter's function
    /// calls its own arguments with (D-3021).
    #[must_use]
    pub(crate) fn asks(&self, def: DefId) -> bool {
        self.requires_of(def).is_some_and(|(_, contract)| {
            !contract.requires.is_empty()
                || contract
                    .params
                    .iter()
                    .flatten()
                    .any(|p| p.shape.checks_value() || p.shape.takes_functions())
        })
    }

    /// Whether the function `def` promises something of its result that a build
    /// checks: by an `ensures` clause, or by a refined alias of its return
    /// type, that of a function in it included (D-3022).
    #[must_use]
    pub(crate) fn promises(&self, def: DefId) -> bool {
        self.ensures_of(def).is_some_and(|(_, contract)| {
            !contract.ensures.is_empty()
                || contract
                    .ret
                    .as_ref()
                    .is_some_and(|r| r.shape.checks_value() || r.shape.takes_functions())
        })
    }

    /// The functions of the interfaces whose package a clause hands on, with
    /// those of the interfaces that these embed (D-2999).
    #[must_use]
    pub(crate) fn handed_on(&self) -> FxHashSet<DefId> {
        let mut out = FxHashSet::default();
        // In whatever order they come, the set is the same.
        for (&f, check) in self.iface_requires.iter().chain(&self.iface_ensures) {
            if check.body.as_ref().is_some_and(hands_on_self)
                && let Some(iface) = self.item(f).and_then(|item| item.parent)
            {
                out.extend(self.iface_fns(DefId::new(f.module, iface)));
            }
        }
        out
    }

    /// The functions that `iface` and the interfaces that it embeds declare,
    /// those of one name included (D-3009).
    #[must_use]
    pub(crate) fn iface_fns(&self, iface: DefId) -> Vec<DefId> {
        declared_interface_fns(iface, &|def| self.item(def)).unwrap_or_default()
    }

    /// The function `name` of the type `ty`: that of its own module, and for a
    /// type of the language that of the module of std which has its functions
    /// (§8.2).
    #[must_use]
    pub(crate) fn type_fn(&self, ty: DefId, name: cheby_iface::Name) -> Option<DefId> {
        let ItemSig::Type(def) = &self.item(ty)?.sig else {
            return None;
        };
        let module = match &def.home {
            Some(home) => self.input.modules().find(home)?,
            None => ty.module,
        };
        let iface = self.input.interfaces().get(module)?;
        iface
            .items
            .iter_enumerated()
            .find(|(_, item)| item.kind == DefKind::Fn && item.name == name)
            .map(|(index, _)| DefId::new(module, index))
    }

    /// The package that declares `def`: std for what the language declares.
    #[must_use]
    pub(crate) fn package(&self, def: DefId) -> Option<PackageId> {
        if def.module == ModuleId::BUILTIN {
            return Some(PackageId::STD);
        }
        self.input
            .modules()
            .get(def.module)
            .map(|info| info.package)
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

    /// Whether the call of `callee` in an interpolation gives the same text for
    /// the same value: neither the type's `show` nor those of its parts reach
    /// foreign code that a constant may not use. What the type parameter of a
    /// function stands for, or a `dyn` value holds, is not known (D-3091).
    #[must_use]
    pub(crate) fn is_function(&self, callee: &Callee) -> bool {
        match callee {
            Callee::Fn { def, dicts, .. } => self.is_function_with(*def, dicts),
            Callee::Iface { dict, .. } => self.is_package_of_functions(dict),
            Callee::Ctor { .. } | Callee::Dyn { .. } | Callee::Value(_) | _ => false,
        }
    }

    /// Whether a call of `def` with the packages `dicts` is a function of its
    /// arguments.
    fn is_function_with(&self, def: DefId, dicts: &[Dict]) -> bool {
        self.fn_sig(def).is_some_and(|sig| {
            sig.reach.as_deref().is_none_or(|reach| {
                let given = |&bound: &u32| {
                    let at = usize::try_from(bound).unwrap_or(usize::MAX);
                    let dict = dicts.get(at);
                    dict.is_some_and(|dict| self.is_package_of_functions(dict))
                };
                reach.foreign.is_none() && reach.calls.is_empty() && reach.bounds.iter().all(given)
            })
        })
    }

    fn is_package_of_functions(&self, dict: &Dict) -> bool {
        match dict {
            Dict::Impl { fns, .. } => fns.iter().all(|f| self.is_function_with(f.def, &f.dicts)),
            Dict::Tuple { elems, .. } => {
                elems.iter().all(|elem| self.is_package_of_functions(elem))
            }
            Dict::Param { .. } | Dict::Embedded { .. } | Dict::Dyn { .. } => false,
        }
    }

    /// Whether `==` on the type `def` calls a function of its own, as some
    /// types of std do (D-342).
    #[must_use]
    pub(crate) fn has_equality(&self, def: DefId) -> bool {
        matches!(
            self.item(def).map(|item| &item.sig),
            Some(ItemSig::Type(t)) if t.hooks.is_some()
        )
    }

    /// Whether a call of `def`, a function outside std, may give a value that a
    /// foreign function got in another call.
    #[must_use]
    pub(crate) fn may_keep(&self, def: DefId) -> bool {
        let reach = self.fn_sig(def).and_then(|sig| sig.reach.as_deref());
        self.keeps_values && !self.is_std(def) && reach.is_some_and(|reach| reach.foreign.is_some())
    }

    /// Whether the type `def` holds itself with larger type arguments than its
    /// own, so that no finite set of types has all that are inside it (D-3094).
    #[must_use]
    pub(crate) fn grows(&self, def: DefId) -> bool {
        self.growing.contains(&def)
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
