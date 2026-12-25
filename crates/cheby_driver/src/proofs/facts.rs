//! What a proof reads of each item, as digests that name other items
//! (D-2881).
//!
//! A line of `cheby.proofs` holds as long as nothing its proof rests on
//! changed: the function's own body and contract, the contracts and types
//! it names, the bodies of the functions the prover reads as definitions
//! (D-2351), and what each of these names in turn. A build cannot ask the
//! prover what it read, so a line hashes all of it, as [`ModuleFacts`] gives
//! it: for each item of a module, a digest of its signature with its
//! contract, one of its body, and the items each of them names.
//!
//! - The digests are over the checked bodies, by path and not by id, with
//!   no place in the source, so moving a line or a comment changes nothing.
//! - Each field is written with its length, so two different bodies never
//!   write the same bytes (D-2670).
//! - The modules of the item's own package are written with `@` for the
//!   package's name, since the same package has another name as a
//!   dependency (D-1857), and its lines hold there too (D-2538).

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::{
    CtorFields, DefId, DefKind, Generics, Globals, IfaceItem, ItemSig, ModuleId, ModuleInterface,
    ModuleTable, PackageId, Refine, Ty, TyKind, TypeDefKind,
};
use cheby_resolve::LocalId;
use cheby_types::checks::hands_on_self;
use cheby_types::thir::{
    self, BinOpKind, Body, Callee, CheckOf, Contract, Dict, ExprId, ExprKind, InterpPart, ListItem,
    Lit, OpImpl, Pat, PatKind, Stmt,
};
use rustc_hash::FxHashMap;

use super::sha256::{self, Digest};
use crate::cache::wire::{Reader, Writer};

/// The marker of an item's own package in a module path.
pub(super) const OWN: &str = "@";

/// An item another names: its module's path, with [`OWN`] for the package of
/// the module that names it, and its name after its kind (`v:` for functions
/// and constants, `t:` for types, aliases and interfaces, `c:` for checks).
pub(super) type Reference = (String, String);

/// A digest, and the items it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Part {
    pub(super) digest: Digest,
    pub(super) names: Vec<Reference>,
    /// The functions in the packages that the part hands on, which only the
    /// line of a pair rests on (D-3046): its proof may use what an interface
    /// promises of them.
    pub(super) given: Vec<Reference>,
}

/// What a proof reads of one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ItemFacts {
    /// Its signature: a function's types and its contract, a type's
    /// constructors, an alias's target.
    pub(super) sig: Part,
    /// Its body: a function's, a constant's or a check's.
    pub(super) body: Option<Part>,
    /// Whether a proof that names the item may read its body: a constant,
    /// a check, a function that the prover may take as a definition, and one of
    /// std that calls a function it is given.
    pub(super) defines: bool,
    /// How many `ensures` lines the function needs before a caller may rely
    /// on its clauses: all of them when a tail call can leave it with a
    /// result that no build checks (D-2533, D-2884), and none otherwise.
    pub(super) needs: u32,
    /// How many the function's own lines need: all of them when it calls itself
    /// where a build checks the result for the outermost call alone, or a local
    /// function of the body does or can leave so (D-3070), and none otherwise.
    pub(super) own: u32,
    /// Whether this is a check of an interface's function with a clause that
    /// hands on the package of `Self` (D-2999).
    pub(super) hands_on: bool,
}

/// What a proof reads of each item of a module, by [`Reference`]'s name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModuleFacts {
    pub(super) items: BTreeMap<String, ItemFacts>,
}

impl ModuleFacts {
    /// The facts as a record of the build cache.
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut names: BTreeSet<&Reference> = BTreeSet::new();
        for part in self
            .items
            .values()
            .flat_map(|i| i.body.iter().chain([&i.sig]))
        {
            names.extend(part.names.iter().chain(&part.given));
        }
        let index: BTreeMap<&Reference, u32> = names.iter().copied().zip(0_u32..).collect();
        let mut w = Writer::new();
        w.len(names.len());
        for (module, name) in names {
            w.str(module);
            w.str(name);
        }
        let part = |w: &mut Writer, part: &Part| {
            w.raw(&part.digest);
            for list in [&part.names, &part.given] {
                w.len(list.len());
                for name in list {
                    w.u32(index.get(name).copied().unwrap_or(u32::MAX));
                }
            }
        };
        w.len(self.items.len());
        for (name, item) in &self.items {
            w.str(name);
            w.u8(u8::from(item.defines)
                | u8::from(item.body.is_some()) << 1
                | u8::from(item.hands_on) << 2);
            w.u32(item.needs);
            w.u32(item.own);
            part(&mut w, &item.sig);
            if let Some(body) = &item.body {
                part(&mut w, body);
            }
        }
        w.finish()
    }

    /// The facts that [`Self::encode`] wrote, or `None` when `bytes` are not
    /// such a record.
    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let mut names = Vec::new();
        for _ in 0..r.len()? {
            names.push((r.str()?.to_owned(), r.str()?.to_owned()));
        }
        let part = |r: &mut Reader<'_>| -> Option<Part> {
            let digest = Digest::try_from(r.take(32)?).ok()?;
            let mut list = || -> Option<Vec<Reference>> {
                let mut found = Vec::new();
                for _ in 0..r.len()? {
                    found.push(names.get(usize::try_from(r.u32()?).ok()?)?.clone());
                }
                Some(found)
            };
            Some(Part {
                digest,
                names: list()?,
                given: list()?,
            })
        };
        let mut items = BTreeMap::new();
        for _ in 0..r.len()? {
            let name = r.str()?.to_owned();
            let flags = r.u8()?;
            let needs = r.u32()?;
            let own = r.u32()?;
            let sig = part(&mut r)?;
            let body = if flags & 2 == 0 {
                None
            } else {
                Some(part(&mut r)?)
            };
            items.insert(
                name,
                ItemFacts {
                    sig,
                    body,
                    defines: flags & 1 != 0,
                    needs,
                    own,
                    hands_on: flags & 4 != 0,
                },
            );
        }
        r.is_done().then_some(Self { items })
    }
}

/// What names the items of a checked module: its own interface with its
/// private items, and those of the modules it reads.
#[derive(Clone, Copy)]
pub(crate) struct Naming<'a> {
    pub(crate) globals: &'a Globals,
    pub(crate) modules: &'a ModuleTable,
    pub(crate) set: &'a cheby_iface::InterfaceSet,
    pub(crate) own: &'a ModuleInterface,
}

impl<'a> Naming<'a> {
    /// The item `def`, or `None` for one the module cannot see.
    pub(crate) fn item(&self, def: DefId) -> Option<&'a IfaceItem> {
        if def.module == self.own.module {
            self.own.item(def.index)
        } else {
            self.set.get(def.module)?.item(def.index)
        }
    }

    fn text(&self, name: cheby_iface::Name) -> &'a str {
        self.globals.names.get(name)
    }

    /// Whether the module is one of std.
    fn is_std(&self) -> bool {
        self.own.package == PackageId::STD
    }

    /// The path of `module` as [`Reference`] writes it.
    fn module(&self, module: ModuleId) -> String {
        let Some(info) = self.modules.get(module) else {
            return String::new();
        };
        if module == ModuleId::BUILTIN {
            return String::new();
        }
        let path = info.path.to_string();
        let own = self.modules.get(self.own.module).map(|i| i.package);
        if info.package == PackageId::STD || own != Some(info.package) {
            return path;
        }
        relative(&path)
    }

    /// The item to name for `def`, a constructor's type and an interface
    /// function's interface, and `def`'s own name in it.
    fn reference(&self, def: DefId) -> Option<(Reference, String)> {
        let item = self.item(def)?;
        let name = self.text(item.name).to_owned();
        let holder = match item.kind {
            DefKind::Ctor | DefKind::InterfaceFn => {
                self.item(DefId::new(def.module, item.parent?))?
            }
            DefKind::Fn
            | DefKind::Type
            | DefKind::Alias
            | DefKind::Const
            | DefKind::Interface
            | DefKind::Test
            | DefKind::Check => item,
        };
        Some((
            (
                self.module(def.module),
                unit(holder.kind, self.text(holder.name)),
            ),
            name,
        ))
    }
}

/// `path`, a module's, with [`OWN`] for its first segment.
pub(super) fn relative(path: &str) -> String {
    match path.split_once("::") {
        Some((_, rest)) => format!("{OWN}::{rest}"),
        None => OWN.to_owned(),
    }
}

/// The name of an item of kind `kind` in [`ModuleFacts::items`].
pub(super) fn unit(kind: DefKind, name: &str) -> String {
    let space = match kind {
        DefKind::Fn | DefKind::Const => "v",
        DefKind::Type
        | DefKind::Alias
        | DefKind::Interface
        | DefKind::Ctor
        | DefKind::InterfaceFn => "t",
        DefKind::Check => "c",
        DefKind::Test => "x",
    };
    format!("{space}:{name}")
}

/// Whether the prover may read a call of the function with the signature
/// `sig` as a function of its arguments: it reaches no foreign function that
/// a constant may not use, and calls through nothing it is given (D-2534,
/// D-2780). Such a function is a definition in the prover's logic, or an
/// unknown function of its arguments, and two calls with equal arguments
/// give equal results.
#[must_use]
pub fn is_logical(sig: &cheby_iface::FnSig) -> bool {
    sig.ret != Ty::NEVER
        && sig.generics.params.iter().all(|p| p.bounds.is_empty())
        && sig.reach.as_deref().is_none_or(|reach| {
            reach.foreign.is_none() && reach.bounds.is_empty() && reach.calls.is_empty()
        })
}

/// Whether a parameter of the function with the signature `sig` is of a
/// function type. The prover reads such a function of std as its body at the
/// call, with the function passed, or through a model of that body (D-2935),
/// so a line hashes the body (D-2966).
fn takes_functions(sig: &cheby_iface::FnSig, globals: &Globals) -> bool {
    sig.params
        .iter()
        .any(|p| matches!(globals.types.kind(p.ty), TyKind::Fn { .. }))
}

/// The facts of the module that `thir` holds the bodies of.
pub(crate) fn of_module(thir: &thir::Module, naming: Naming<'_>) -> ModuleFacts {
    let fns: FxHashMap<DefId, &thir::FnDef> = thir.fns.iter().map(|f| (f.def, f)).collect();
    let requires: FxHashMap<DefId, &thir::FnDef> = thir
        .fns
        .iter()
        .filter_map(|f| match f.check_of {
            Some(CheckOf::Requires(of)) => Some((of, f)),
            Some(
                CheckOf::Checked(_)
                | CheckOf::Invariant(_)
                | CheckOf::Refinement(_)
                | CheckOf::Interface { .. },
            )
            | None => None,
        })
        .collect();
    let consts: FxHashMap<DefId, &Body> = thir.consts.iter().map(|c| (c.def, &c.body)).collect();
    let mut items = BTreeMap::new();
    for (index, item) in naming.own.items.iter_enumerated() {
        if !naming.own.is_current(index)
            || matches!(
                item.kind,
                DefKind::Ctor | DefKind::InterfaceFn | DefKind::Test
            )
        {
            continue;
        }
        let def = DefId::new(naming.own.module, index);
        let f = fns.get(&def).copied();
        let mut sig = Canon::new(naming);
        sig.sig(item);
        let mut skips = Skips::default();
        if item.kind == DefKind::Fn {
            sig.contract_of(f, requires.get(&def).copied());
            if let Some(body) = f.and_then(|f| f.body.as_ref()) {
                skips = skipped(body, def, naming);
            }
        }
        let body = f
            .and_then(|f| f.body.as_ref())
            .or_else(|| consts.get(&def).copied())
            .map(|body| {
                let mut canon = Canon::new(naming);
                canon.body(body);
                canon.finish()
            });
        items.insert(
            unit(item.kind, naming.text(item.name)),
            ItemFacts {
                sig: sig.finish(),
                body,
                needs: skips.needs,
                own: skips.own,
                hands_on: f.is_some_and(|f| {
                    matches!(f.check_of, Some(CheckOf::Interface { .. }))
                        && f.body.as_ref().is_some_and(hands_on_self)
                }),
                defines: match &item.sig {
                    ItemSig::Fn(sig) if item.kind == DefKind::Fn => {
                        is_logical(sig) || naming.is_std() && takes_functions(sig, naming.globals)
                    }
                    ItemSig::Fn(_)
                    | ItemSig::Type(_)
                    | ItemSig::Ctor(_)
                    | ItemSig::Alias(_)
                    | ItemSig::Const(_)
                    | ItemSig::Interface(_)
                    | ItemSig::InterfaceFn(_)
                    | ItemSig::Test
                    | ItemSig::Error => true,
                },
            },
        );
    }
    ModuleFacts { items }
}

/// What leaves a function without the check of its result.
#[derive(Clone, Copy, Default)]
struct Skips {
    needs: u32,
    own: u32,
}

/// The `ensures` checks of `body`, the body of `def`, that a call in tail
/// position or modulo cons skips (D-2533, D-3070).
fn skipped(body: &Body, def: DefId, naming: Naming<'_>) -> Skips {
    let contract = |id: ExprId| match body.expr(id).map(|e| &e.kind) {
        Some(ExprKind::Contracted { contract, .. }) => Some(contract),
        _ => None,
    };
    // A caller relies on what the functions in a result call their arguments
    // with. The wrapper that checks it has no line, so nothing says that it is
    // proved (D-3022).
    let unproved = |id: ExprId| {
        let ret = contract(id).and_then(|c| c.ret.as_ref());
        ret.is_some_and(|r| r.shape.takes_functions())
    };
    let clauses = |id: ExprId| {
        unproved(id)
            || contract(id).is_some_and(|c| {
                let checked = c.ret.as_ref().is_some_and(|r| r.shape.checks_value());
                checked || !c.ensures.is_empty()
            })
    };
    let exits_of = |id: ExprId, calls: &dyn Fn(&Callee) -> bool| {
        if clauses(id) {
            exits(body, id, calls)
        } else {
            Exits::default()
        }
    };
    let outer = exits_of(
        body.value,
        &|callee| matches!(callee, Callee::Fn { def: to, .. } if *to == def),
    );
    // The wrapper of the result is made once too where the function repeats, and
    // no proof of the function's own rests on it.
    let mut never = outer.leaves && unproved(body.value);
    let mut inner = Exits::default();
    for id in cheby_types::checks::in_order(body) {
        let Some(ExprKind::LocalFn {
            local,
            body: result,
            ..
        }) = body.expr(id).map(|e| &e.kind)
        else {
            continue;
        };
        let found = exits_of(*result, &|callee| {
            let Callee::Value(target) = callee else {
                return false;
            };
            let kind = body.expr(*target).map(|e| &e.kind);
            matches!(kind, Some(ExprKind::SelfRef { local: to }) if to == local)
        });
        inner.leaves |= found.leaves;
        inner.repeats |= found.repeats;
        never |= found.leaves && unproved(*result);
    }
    let all = if never {
        u32::MAX
    } else if outer.any() || inner.any() {
        let checks =
            cheby_types::checks::checks(body, true, &naming.globals.types, &|d| naming.item(d));
        let count = checks
            .iter()
            .filter(|c| matches!(c, thir::Check::Ensures { .. }))
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    } else {
        0
    };
    let when = |needed: bool| if needed { all } else { 0 };
    Skips {
        needs: when(outer.leaves || never),
        own: when(outer.repeats || inner.any()),
    }
}

/// The results of a function that no build checks against the arguments of the
/// call that gives them.
#[derive(Clone, Copy, Default)]
struct Exits {
    /// The result of the function can be that of a tail call, which nothing
    /// checks for the function itself (D-2533).
    leaves: bool,
    /// The function can call itself in tail position or modulo cons: its
    /// proofs assume its clauses of the inner call, and a build checks them for
    /// the outermost call alone (D-3070).
    repeats: bool,
}

impl Exits {
    const fn any(self) -> bool {
        self.leaves || self.repeats
    }
}

/// The unchecked results of the function whose value is the expression `id`.
/// `calls` says of a callee whether it is the function itself.
fn exits(body: &Body, id: ExprId, calls: &dyn Fn(&Callee) -> bool) -> Exits {
    let mut out = Exits::default();
    // Each expression with whether data is built around it: then its value is a
    // part of the result, and only a call of the function itself is no ordinary
    // call. Any part counts, not only the last one (§5.15.4), which asks for
    // more lines than it must and reads no order.
    let mut work = vec![(id, false)];
    while let Some((id, inside)) = work.pop() {
        let Some(expr) = body.expr(id) else {
            continue;
        };
        match &expr.kind {
            ExprKind::Contracted { body, .. } => work.push((*body, inside)),
            ExprKind::Block { tail, .. } => work.extend(tail.map(|tail| (tail, inside))),
            ExprKind::Case { arms, .. } => work.extend(arms.iter().map(|a| (a.body, inside))),
            ExprKind::Binary {
                op: BinOpKind::And | BinOpKind::Or,
                rhs,
                ..
            } => work.push((*rhs, inside)),
            ExprKind::Call {
                callee: Callee::Ctor { .. },
                args,
            } => work.extend(args.iter().map(|&arg| (arg, true))),
            ExprKind::Record { fields, .. } => {
                work.extend(fields.iter().map(|&(_, value)| (value, true)));
            }
            ExprKind::RecordUpdate { fields, .. } => {
                work.extend(fields.iter().map(|field| (field.value, true)));
            }
            ExprKind::Tuple(elems) => work.extend(elems.iter().map(|&elem| (elem, true))),
            ExprKind::List { items } => work.extend(items.iter().map(|item| match item {
                ListItem::Elem(e) | ListItem::Spread(e) => (*e, true),
            })),
            ExprKind::Call { callee, .. } if calls(callee) => out.repeats = true,
            ExprKind::Call { .. }
            | ExprKind::Binary {
                imp: OpImpl::Call(_),
                ..
            }
            | ExprKind::Neg {
                imp: OpImpl::Call(_),
                ..
            } => out.leaves |= !inside,
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Field { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::Refined { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error => {}
            // A kind added since may be any call (D-3058).
            _ => {
                return Exits {
                    leaves: true,
                    repeats: true,
                };
            }
        }
    }
    out
}

/// Writes one part of an item by path.
struct Canon<'a> {
    naming: Naming<'a>,
    out: Vec<u8>,
    names: BTreeSet<Reference>,
    /// [`Part::given`].
    given: BTreeSet<Reference>,
    /// The locals met so far, numbered in the order they are written, so a
    /// contract does not change with the locals of the body it came with.
    locals: FxHashMap<LocalId, usize>,
    /// The expressions written so far: a second use writes its number.
    exprs: FxHashMap<ExprId, usize>,
}

impl<'a> Canon<'a> {
    fn new(naming: Naming<'a>) -> Self {
        Self {
            naming,
            out: Vec::new(),
            names: BTreeSet::new(),
            given: BTreeSet::new(),
            locals: FxHashMap::default(),
            exprs: FxHashMap::default(),
        }
    }

    fn finish(self) -> Part {
        Part {
            digest: sha256::digest(&self.out),
            names: self.names.into_iter().collect(),
            given: self.given.into_iter().collect(),
        }
    }

    /// The tag of what follows: one short word per kind of node.
    fn tag(&mut self, tag: &str) {
        self.str(tag);
    }

    fn num(&mut self, n: usize) {
        let n = u64::try_from(n).unwrap_or(u64::MAX);
        self.out.extend_from_slice(&n.to_le_bytes());
    }

    fn str(&mut self, text: &str) {
        self.num(text.len());
        self.out.extend_from_slice(text.as_bytes());
    }

    fn flag(&mut self, flag: bool) {
        self.out.push(u8::from(flag));
    }

    /// The item `def`, which the part names.
    fn def(&mut self, def: DefId) {
        match self.naming.reference(def) {
            Some((reference, name)) => {
                self.str(&reference.0);
                self.str(&reference.1);
                self.str(&name);
                if !reference.0.is_empty() {
                    self.names.insert(reference);
                }
            }
            // No item of a checked module names one it cannot see. A name
            // that no module has keeps such a line from holding.
            None => {
                self.names.insert((String::new(), "?".to_owned()));
            }
        }
    }

    fn local(&mut self, local: LocalId) {
        let next = self.locals.len();
        let n = *self.locals.entry(local).or_insert(next);
        self.num(n);
    }

    fn ty(&mut self, ty: Ty) {
        match self.naming.globals.types.kind(ty) {
            TyKind::Error => self.tag("error"),
            TyKind::Never => self.tag("never"),
            TyKind::Named { def, args } => {
                self.tag("named");
                self.def(*def);
                self.tys(args);
            }
            TyKind::Tuple(elems) => {
                self.tag("tuple");
                self.tys(elems);
            }
            TyKind::Fn { params, ret } => {
                self.tag("fn");
                self.tys(params);
                self.ty(*ret);
            }
            TyKind::Param(p) => {
                self.tag("param");
                self.str(&p.as_u32().to_string());
            }
            TyKind::Dyn { iface, args } => {
                self.tag("dyn");
                self.def(*iface);
                self.tys(args);
            }
        }
    }

    fn tys(&mut self, tys: &[Ty]) {
        self.num(tys.len());
        for &ty in tys {
            self.ty(ty);
        }
    }

    fn generics(&mut self, generics: &Generics) {
        self.num(generics.len());
        for param in &generics.params {
            self.num(param.bounds.len());
        }
    }

    fn shape(&mut self, shape: &Refine) {
        let elems = |this: &mut Self, elems: &[Option<Refine>]| {
            this.num(elems.len());
            for elem in elems {
                this.opt_shape(elem.as_ref());
            }
        };
        match shape {
            Refine::Param(p) => {
                self.tag("param");
                self.str(&p.as_u32().to_string());
            }
            Refine::Check { alias, inner } => {
                self.tag("check");
                self.def(*alias);
                self.opt_shape(inner.as_deref());
            }
            Refine::List(inner) => {
                self.tag("list");
                self.shape(inner);
            }
            Refine::Set(inner) => {
                self.tag("set");
                self.shape(inner);
            }
            Refine::Map { key, value } => {
                self.tag("map");
                self.opt_shape(key.as_deref());
                self.opt_shape(value.as_deref());
            }
            Refine::Tuple(parts) => {
                self.tag("tuple");
                elems(self, parts);
            }
            Refine::Named { def, args } => {
                self.tag("named");
                self.def(*def);
                elems(self, args);
            }
            Refine::Fn(params) => {
                self.tag("fn");
                elems(self, params);
            }
        }
    }

    fn opt_shape(&mut self, shape: Option<&Refine>) {
        self.flag(shape.is_some());
        if let Some(shape) = shape {
            self.shape(shape);
        }
    }

    /// The signature of `item`, without a function's contract. A type names
    /// the check of its constructions and an alias that of its condition.
    fn sig(&mut self, item: &IfaceItem) {
        let own = self.naming.own;
        let check = |this: &mut Self, name: Option<cheby_iface::Name>| {
            this.flag(name.is_some());
            if let Some(name) = name {
                this.names.insert((
                    this.naming.module(own.module),
                    unit(DefKind::Check, this.naming.text(name)),
                ));
            }
        };
        match &item.sig {
            ItemSig::Fn(sig) => {
                self.tag("fn");
                self.generics(&sig.generics);
                self.num(sig.params.len());
                for param in &sig.params {
                    self.ty(param.ty);
                }
                self.ty(sig.ret);
                self.flag(is_logical(sig));
            }
            ItemSig::Type(def) => {
                self.generics(&def.generics);
                match &def.kind {
                    TypeDefKind::Builtin(builtin) => {
                        self.tag("builtin");
                        self.str(&format!("{builtin:?}"));
                    }
                    TypeDefKind::External => self.tag("external"),
                    TypeDefKind::Adt { ctors } => {
                        self.tag("type");
                        self.num(ctors.len());
                        for &ctor in ctors {
                            self.ctor(own.item(ctor));
                        }
                    }
                }
                check(self, def.check);
            }
            ItemSig::Alias(def) => {
                self.tag("alias");
                self.generics(&def.generics);
                self.ty(def.target);
                self.opt_shape(def.shape.as_ref());
                check(self, def.refinement.as_ref().map(|r| r.check));
            }
            ItemSig::Const(sig) => {
                self.tag("const");
                self.ty(sig.ty);
            }
            // What its contract checks and wraps says whether a function that
            // calls through it is proved, and what the proof knows of the
            // result (D-2904, D-2966, D-2995).
            ItemSig::Interface(def) => {
                self.tag("interface");
                self.num(def.embeds.len());
                for &embed in &def.embeds {
                    self.def(embed);
                }
                self.num(def.fns.len());
                for &f in &def.fns {
                    let Some(item) = own.item(f) else {
                        continue;
                    };
                    self.str(self.naming.text(item.name));
                    let ItemSig::InterfaceFn(sig) = &item.sig else {
                        continue;
                    };
                    self.num(sig.params.len());
                    for param in &sig.params {
                        self.ty(param.ty);
                    }
                    self.ty(sig.ret);
                    let contract = sig.contract.as_deref();
                    check(self, contract.and_then(|c| c.check));
                    check(self, contract.and_then(|c| c.ensures_check));
                    let wraps = contract.map_or(&[][..], |c| &c.wraps);
                    self.num(wraps.len());
                    for &(index, name) in wraps {
                        self.str(&index.to_string());
                        check(self, Some(name));
                    }
                    check(self, contract.and_then(|c| c.result_wrap));
                }
            }
            ItemSig::Ctor(_) | ItemSig::InterfaceFn(_) | ItemSig::Test | ItemSig::Error => {
                self.tag("none");
            }
        }
    }

    fn ctor(&mut self, item: Option<&IfaceItem>) {
        let Some(item) = item else {
            return;
        };
        self.str(self.naming.text(item.name));
        if let ItemSig::Ctor(sig) = &item.sig {
            match &sig.fields {
                CtorFields::Unit => self.tag("unit"),
                CtorFields::Positional(tys) => {
                    self.tag("positional");
                    self.tys(tys);
                }
                CtorFields::Named(fields) => {
                    self.tag("named");
                    self.num(fields.len());
                    for &(name, ty) in fields {
                        self.str(self.naming.text(name));
                        self.ty(ty);
                    }
                }
            }
            // What a construction wraps in a field, which says what a proof
            // may assume of the closure written there (D-2966).
            self.num(sig.wraps.len());
            for (index, shape) in &sig.wraps {
                self.str(&index.to_string());
                self.shape(shape);
            }
        }
    }

    /// The contract of the function `f`, as a caller's proof reads it: from
    /// its body, or for one without a body, from the check of its `requires`
    /// clauses and from its foreign checks.
    fn contract_of(&mut self, f: Option<&thir::FnDef>, requires: Option<&thir::FnDef>) {
        self.flag(f.is_some_and(|f| f.native_external.is_some()));
        self.flag(f.is_some_and(|f| f.js_external.is_some()));
        let own = f.and_then(|f| f.body.as_ref());
        let check = requires.and_then(|f| f.body.as_ref());
        let foreign = f.and_then(|f| f.foreign_checks.as_deref());
        match own {
            Some(body) => self.clauses(body),
            None => {
                for body in [check, foreign] {
                    self.flag(body.is_some());
                    if let Some(body) = body {
                        self.locals.clear();
                        self.exprs.clear();
                        self.clauses(body);
                    }
                }
            }
        }
    }

    /// The clauses of the contract around `body`'s value.
    fn clauses(&mut self, body: &Body) {
        self.params(body);
        let contract = match body.expr(body.value).map(|e| &e.kind) {
            Some(ExprKind::Contracted { contract, .. }) => Some(contract),
            _ => None,
        };
        self.flag(contract.is_some());
        if let Some(contract) = contract {
            self.contract(body, contract);
        }
    }

    fn params(&mut self, body: &Body) {
        self.num(body.params.len());
        for &param in &body.params {
            self.local(param);
            self.ty(body.local(param).map_or(Ty::ERROR, |l| l.ty));
        }
    }

    fn contract(&mut self, body: &Body, contract: &Contract) {
        self.num(contract.params.len());
        for refined in &contract.params {
            self.opt_shape(refined.as_ref().map(|r| &r.shape));
        }
        self.num(contract.requires.len());
        for clause in &contract.requires {
            self.expr(body, clause.cond);
            self.opt_expr(body, clause.message);
        }
        self.opt_expr(body, contract.decreases);
        self.opt_shape(contract.ret.as_ref().map(|r| &r.shape));
        self.num(contract.fields.len());
        for field in &contract.fields {
            self.def(field.ctor);
            self.str(&field.index.to_string());
            self.shape(&field.refined.shape);
        }
        self.num(contract.ensures.len());
        for clause in &contract.ensures {
            self.pat(&clause.pat);
            self.expr(body, clause.cond);
            self.opt_expr(body, clause.message);
        }
    }

    /// A whole body: everything under its value, which holds every check
    /// that [`cheby_types::checks::checks`] lists.
    fn body(&mut self, body: &Body) {
        self.params(body);
        self.ty(body.ret);
        self.expr(body, body.value);
    }

    fn opt_expr(&mut self, body: &Body, id: Option<ExprId>) {
        self.flag(id.is_some());
        if let Some(id) = id {
            self.expr(body, id);
        }
    }

    fn exprs(&mut self, body: &Body, ids: &[ExprId]) {
        self.num(ids.len());
        for &id in ids {
            self.expr(body, id);
        }
    }

    #[expect(clippy::too_many_lines, reason = "one arm per kind of expression")]
    fn expr(&mut self, body: &Body, id: ExprId) {
        if let Some(&n) = self.exprs.get(&id) {
            self.tag("again");
            self.num(n);
            return;
        }
        self.exprs.insert(id, self.exprs.len());
        let Some(expr) = body.expr(id) else {
            self.tag("missing");
            return;
        };
        self.ty(expr.ty);
        for dict in thir::held_dicts(&expr.kind) {
            self.give(dict);
        }
        match &expr.kind {
            ExprKind::Lit(lit) => {
                self.tag("lit");
                self.lit(lit);
            }
            ExprKind::Local(local) => {
                self.tag("local");
                self.local(*local);
            }
            ExprKind::Ctor { ctor, .. } => {
                self.tag("ctor");
                self.def(*ctor);
            }
            ExprKind::Call { callee, args } => {
                self.tag("call");
                self.callee(body, callee);
                let written = body.call_sites.iter().find(|s| s.call == id);
                self.flag(written.is_some());
                if let Some(site) = written {
                    self.def(site.written);
                }
                self.exprs(body, args);
            }
            ExprKind::Block { stmts, tail } => {
                self.tag("block");
                self.num(stmts.len());
                for stmt in stmts {
                    self.stmt(body, stmt);
                }
                self.opt_expr(body, *tail);
            }
            ExprKind::FnRef { def, ty_args, .. } => {
                self.tag("fnref");
                self.def(*def);
                self.tys(ty_args);
            }
            ExprKind::ConstRef { def } => {
                self.tag("const");
                self.def(*def);
            }
            ExprKind::Closure {
                params,
                body: inner,
            } => {
                self.tag("closure");
                self.fn_params(params);
                self.expr(body, *inner);
            }
            ExprKind::LocalFn {
                local,
                params,
                body: inner,
            } => {
                self.tag("localfn");
                self.local(*local);
                self.fn_params(params);
                self.expr(body, *inner);
            }
            ExprKind::SelfRef { local } => {
                self.tag("self");
                self.local(*local);
            }
            ExprKind::Case { subjects, arms, .. } => {
                self.tag("case");
                self.exprs(body, subjects);
                self.num(arms.len());
                for arm in arms {
                    self.num(arm.pats.len());
                    for pat in &arm.pats {
                        self.pat(pat);
                    }
                    self.opt_expr(body, arm.guard);
                    self.expr(body, arm.body);
                }
            }
            ExprKind::Field {
                base,
                index_per_ctor,
                ..
            } => {
                self.tag("field");
                self.expr(body, *base);
                self.step(index_per_ctor);
            }
            ExprKind::Record { ctor, fields, .. } => {
                self.tag("record");
                self.def(*ctor);
                self.num(fields.len());
                for &(index, field) in fields {
                    self.str(&index.to_string());
                    self.expr(body, field);
                }
            }
            ExprKind::RecordUpdate { base, fields } => {
                self.tag("update");
                self.expr(body, *base);
                self.num(fields.len());
                for field in fields {
                    self.num(field.inner.len());
                    for step in field.steps() {
                        self.step(step);
                    }
                    self.expr(body, field.value);
                }
            }
            ExprKind::Tuple(elems) => {
                self.tag("tuple");
                self.exprs(body, elems);
            }
            ExprKind::List { items } => {
                self.tag("list");
                self.num(items.len());
                for item in items {
                    let (spread, e) = match item {
                        ListItem::Elem(e) => (false, e),
                        ListItem::Spread(e) => (true, e),
                    };
                    self.flag(spread);
                    self.expr(body, *e);
                }
            }
            ExprKind::Binary { op, lhs, rhs, imp } => {
                self.tag("binary");
                self.tag(op_text(*op));
                self.imp(body, imp);
                self.expr(body, *lhs);
                self.expr(body, *rhs);
            }
            ExprKind::Not(e) => {
                self.tag("not");
                self.expr(body, *e);
            }
            ExprKind::Neg { operand, imp } => {
                self.tag("neg");
                self.imp(body, imp);
                self.expr(body, *operand);
            }
            ExprKind::Interpolate { parts } => {
                self.tag("interpolate");
                self.num(parts.len());
                for part in parts {
                    match part {
                        InterpPart::Text(text) => {
                            self.tag("text");
                            self.str(text);
                        }
                        InterpPart::Value { expr, debug, show } => {
                            self.tag("value");
                            self.flag(*debug);
                            // Its clauses are checked here (D-2953).
                            if let Some(show) = show {
                                self.callee(body, show);
                            }
                            self.expr(body, *expr);
                        }
                    }
                }
            }
            ExprKind::Panic { message, .. } => {
                self.tag("panic");
                self.opt_expr(body, *message);
            }
            ExprKind::DynCoerce { value, iface, .. } => {
                self.tag("todyn");
                self.def(*iface);
                self.expr(body, *value);
            }
            ExprKind::Contracted {
                body: inner,
                contract,
            } => {
                self.tag("contracted");
                self.contract(body, contract);
                self.expr(body, *inner);
            }
            ExprKind::Refined { value, check } => {
                self.tag("refined");
                self.shape(&check.shape);
                self.expr(body, *value);
            }
            // The place of a call site is in no proof (D-1631).
            ExprKind::CallSite(_) => self.tag("callsite"),
            // An expression with an error is in no checked body, and a kind
            // added later must be written before a line can hold.
            ExprKind::Error | _ => {
                self.tag("unknown");
                self.names.insert((String::new(), "?".to_owned()));
            }
        }
    }

    fn stmt(&mut self, body: &Body, stmt: &Stmt) {
        match stmt {
            Stmt::Let { pat, init } => {
                self.tag("let");
                self.expr(body, *init);
                self.pat(pat);
            }
            Stmt::Expr(e) => {
                self.tag("expr");
                self.expr(body, *e);
            }
            Stmt::Assert { cond, message } => {
                self.tag("assert");
                self.expr(body, *cond);
                self.opt_expr(body, *message);
            }
            Stmt::LetAssert { pat, init, message } => {
                self.tag("letassert");
                self.expr(body, *init);
                self.pat(pat);
                self.opt_expr(body, *message);
            }
            _ => {
                self.tag("unknown");
                self.names.insert((String::new(), "?".to_owned()));
            }
        }
    }

    fn step(&mut self, step: &[(DefId, u32)]) {
        self.num(step.len());
        for &(ctor, index) in step {
            self.def(ctor);
            self.str(&index.to_string());
        }
    }

    fn fn_params(&mut self, params: &[thir::Param]) {
        self.num(params.len());
        for param in params {
            self.pat(&param.pat);
            self.opt_shape(param.refine.as_ref().map(|r| &r.shape));
        }
    }

    fn callee(&mut self, body: &Body, callee: &Callee) {
        match callee {
            Callee::Fn { def, ty_args, .. } => {
                self.tag("fn");
                self.def(*def);
                self.tys(ty_args);
            }
            Callee::Ctor { ctor, .. } => {
                self.tag("ctor");
                self.def(*ctor);
            }
            Callee::Iface { iface_fn, .. } => {
                self.tag("iface");
                self.def(*iface_fn);
            }
            Callee::Dyn { iface_fn } => {
                self.tag("dyn");
                self.def(*iface_fn);
            }
            Callee::Value(e) => {
                self.tag("value");
                self.expr(body, *e);
            }
            _ => {
                self.tag("unknown");
                self.names.insert((String::new(), "?".to_owned()));
            }
        }
    }

    /// Notes the functions of the package `dict` and of those inside it. Which
    /// they are follows from the types, which the digest covers.
    fn give(&mut self, dict: &Dict) {
        match dict {
            Dict::Impl { fns, .. } => {
                for f in fns {
                    let named = self.naming.reference(f.def).map(|(reference, _)| reference);
                    let unknown = || (String::new(), "?".to_owned());
                    self.given.insert(named.unwrap_or_else(unknown));
                    f.dicts.iter().for_each(|dict| self.give(dict));
                }
            }
            Dict::Embedded { of, .. } => self.give(of),
            Dict::Tuple { elems, .. } => elems.iter().for_each(|dict| self.give(dict)),
            Dict::Param { .. } | Dict::Dyn { .. } => {}
        }
    }

    fn imp(&mut self, body: &Body, imp: &OpImpl) {
        match imp {
            OpImpl::Builtin => self.tag("builtin"),
            OpImpl::Call(callee) => {
                self.tag("call");
                self.callee(body, callee);
            }
        }
    }

    fn lit(&mut self, lit: &Lit) {
        match lit {
            Lit::Int(n) => {
                self.tag("int");
                self.str(&n.to_string());
            }
            Lit::Float(f) => {
                self.tag("float");
                self.str(&f.wide.to_bits().to_string());
                self.str(&f.narrow.to_bits().to_string());
            }
            Lit::Str(text) => {
                self.tag("str");
                self.str(text);
            }
            _ => {
                self.tag("unknown");
                self.names.insert((String::new(), "?".to_owned()));
            }
        }
    }

    fn pat(&mut self, pat: &Pat) {
        self.ty(pat.ty);
        let pats = |this: &mut Self, pats: &[Pat]| {
            this.num(pats.len());
            for pat in pats {
                this.pat(pat);
            }
        };
        match &pat.kind {
            PatKind::Wild => self.tag("wild"),
            PatKind::Bind(local) => {
                self.tag("bind");
                self.local(*local);
            }
            PatKind::Lit(lit) => {
                self.tag("lit");
                self.lit(lit);
            }
            PatKind::Ctor { ctor, fields } => {
                self.tag("ctor");
                self.def(*ctor);
                self.num(fields.len());
                for (index, field) in fields {
                    self.str(&index.to_string());
                    self.pat(field);
                }
            }
            PatKind::Tuple(elems) => {
                self.tag("tuple");
                pats(self, elems);
            }
            PatKind::List {
                prefix,
                rest,
                suffix,
            } => {
                self.tag("list");
                pats(self, prefix);
                self.flag(rest.is_some());
                if let Some(rest) = rest {
                    self.pat(rest);
                }
                pats(self, suffix);
            }
            PatKind::Or(alternatives) => {
                self.tag("or");
                pats(self, alternatives);
            }
            PatKind::As { pat, local } => {
                self.tag("as");
                self.pat(pat);
                self.local(*local);
            }
            _ => {
                self.tag("unknown");
                self.names.insert((String::new(), "?".to_owned()));
            }
        }
    }
}

/// The operator `op` as it is written.
const fn op_text(op: BinOpKind) -> &'static str {
    match op {
        BinOpKind::Or => "||",
        BinOpKind::And => "&&",
        BinOpKind::Eq => "==",
        BinOpKind::Ne => "!=",
        BinOpKind::Lt => "<",
        BinOpKind::Le => "<=",
        BinOpKind::Gt => ">",
        BinOpKind::Ge => ">=",
        BinOpKind::BitOr => "|",
        BinOpKind::BitXor => "^",
        BinOpKind::BitAnd => "&",
        BinOpKind::Shl => "<<",
        BinOpKind::Shr => ">>",
        BinOpKind::Add => "+",
        BinOpKind::Sub => "-",
        BinOpKind::Mul => "*",
        BinOpKind::Div => "/",
        BinOpKind::Rem => "%",
    }
}
