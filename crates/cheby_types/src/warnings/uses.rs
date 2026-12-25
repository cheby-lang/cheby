//! What a module uses, as the warning passes need it: every written path
//! and name with its resolution and the item that holds it, and every
//! item THIR refers to, implicit references such as satisfying functions
//! of a dictionary included.

use cheby_diag::{Span, TextRange};
use cheby_iface::{
    DefId, DefIndex, DefKind, Generics, Ice, IfaceItem, ItemSig, ModuleId, ModuleInterface, Name,
    Namespace, Ty, TypeDefKind,
};
use cheby_resolve::Res;
use cheby_syntax::NodeId;
use cheby_syntax::ast::{AstNode, AstToken, FieldInit, Interpolation, PathNode};

use crate::ifaces::{self, IfaceCx};
use crate::thir::{self, Callee, Dict, ExprKind, InterpPart, OpImpl, PatKind, UpdateField};
use crate::{Tests, TypesInput};

/// A written path, or a name that is not a path (the root of an
/// interpolation, a punned field initializer), with its resolution.
#[derive(Clone, Debug)]
pub(crate) struct PathUse {
    pub res: Res,
    /// The path or the name, without trivia.
    pub span: Span,
    /// The top-level item whose signature or body holds it.
    pub owner: Option<DefIndex>,
    /// The first segment, if the interner knows it.
    pub first: Option<Name>,
    /// How many segments: 1 for a plain name.
    pub segments: usize,
    /// The path as written, such as `text::yell`.
    pub text: String,
}

impl PathUse {
    /// The module-scope names this use goes through: the first segment in
    /// the namespace it is looked up in. A qualified path starts with a
    /// module (value namespace) or an interface (type namespace); a plain
    /// name is looked up in the namespace of what it resolved to. Locals
    /// and type parameters go through no module-scope name.
    pub(super) fn scope_keys(
        &self,
        input: &TypesInput<'_>,
        own: &ModuleInterface,
    ) -> Vec<(Namespace, Name)> {
        let Some(first) = self.first else {
            return Vec::new();
        };
        let both = || vec![(Namespace::Type, first), (Namespace::Value, first)];
        if self.segments > 1 {
            let upper = input
                .globals
                .names
                .get(first)
                .starts_with(|c: char| c.is_ascii_uppercase());
            let ns = if upper {
                Namespace::Type
            } else {
                Namespace::Value
            };
            return vec![(ns, first)];
        }
        match self.res {
            Res::Local(_) | Res::TyParam(_) | Res::SelfTy => Vec::new(),
            Res::Module(_) => vec![(Namespace::Value, first)],
            Res::Err => both(),
            Res::Def(def) => match input.item(own, def).ok().and_then(|i| i.kind.namespace()) {
                Some(ns) => vec![(ns, first)],
                None => both(),
            },
        }
    }
}

/// Whether every body of the module checked: THIR holds every function
/// with a body, constant and test, so it holds every implicit use. A body
/// with an error is not in THIR, and the uses it would make through
/// dictionaries, operators and interpolation are unknown, so warnings
/// that count them are not given. The tests of a std module do not count,
/// since user builds skip them.
pub(super) fn thir_is_complete(input: &TypesInput<'_>, thir: &thir::Module) -> bool {
    first_dropped(input, thir, Tests::SkipOthers).is_none()
}

/// The first body of the module, in item order, that is not in THIR: one
/// that [`check_bodies_with`](crate::check_bodies_with) checks under `tests`
/// and did not return.
pub(super) fn first_dropped(
    input: &TypesInput<'_>,
    thir: &thir::Module,
    tests: Tests,
) -> Option<DefIndex> {
    let mut checked: Vec<DefIndex> = thir
        .fns
        .iter()
        // An `@external` function with clauses has a body of them, which
        // the checker keeps only as its checks (D-2622, D-2769).
        .filter(|f| f.body.is_some() || f.native_external.is_some() || f.js_external.is_some())
        .map(|f| f.def.index)
        .chain(thir.consts.iter().map(|c| c.def.index))
        .chain(thir.tests.iter().map(|t| t.def.index))
        .collect();
    checked.sort_unstable();
    let skip_tests = tests.skipped_in(input.package);
    input
        .resolved
        .bodies
        .keys()
        .copied()
        .filter(|index| {
            let skipped = skip_tests
                && input
                    .resolved
                    .item(*index)
                    .is_some_and(|i| i.kind == DefKind::Test);
            !skipped && checked.binary_search(index).is_err()
        })
        .min()
}

/// The top-level item that holds `index`: itself, or a constructor's type
/// or an interface function's interface.
pub(super) fn top_level(input: &TypesInput<'_>, index: DefIndex) -> DefIndex {
    input
        .resolved
        .item(index)
        .and_then(|item| item.parent)
        .unwrap_or(index)
}

/// The text ranges of the module's top-level items, sorted by start.
fn item_ranges(input: &TypesInput<'_>) -> Vec<(TextRange, DefIndex)> {
    let mut ranges: Vec<(TextRange, DefIndex)> = input
        .resolved
        .items
        .iter_enumerated()
        // A contract's check shares its function's node (D-2622).
        .filter(|(_, item)| item.parent.is_none() && item.kind != DefKind::Check)
        .filter_map(|(index, item)| {
            let node = input.tree.node(item.node)?;
            Some((node.text_range(), index))
        })
        .collect();
    ranges.sort_by_key(|&(range, index)| (range.start(), index));
    ranges
}

/// The top-level item whose text holds `range`.
fn owner_of(ranges: &[(TextRange, DefIndex)], range: TextRange) -> Option<DefIndex> {
    let after = ranges.partition_point(|&(r, _)| r.start() <= range.start());
    let (candidate, index) = ranges.get(after.checked_sub(1)?)?;
    candidate.contains_range(range).then_some(*index)
}

/// Every path of the module's signatures and bodies and every name of
/// its bodies, sorted by position.
///
/// # Errors
///
/// An [`Ice`] when a recorded node is missing from the tree or is not a
/// path or a name.
pub(crate) fn path_uses(input: &TypesInput<'_>) -> Result<Vec<PathUse>, Ice> {
    path_uses_of(input, |_| true)
}

/// The uses of [`path_uses`] whose resolution is `wanted`, sorted by
/// position. The rest cost a look at their resolution alone.
///
/// # Errors
///
/// As [`path_uses`].
#[expect(
    clippy::iter_over_hash_type,
    reason = "the uses are sorted before they are returned"
)]
pub(crate) fn path_uses_of(
    input: &TypesInput<'_>,
    wanted: impl Fn(Res) -> bool,
) -> Result<Vec<PathUse>, Ice> {
    let ranges = std::cell::LazyCell::new(|| item_ranges(input));
    let mut out = Vec::new();
    for (&node, &res) in &input.resolved.sig_paths {
        if wanted(res) {
            out.push(path_use(input, node, res, None, &ranges)?);
        }
    }
    for (&index, body) in &input.resolved.bodies {
        for (&node, &res) in &body.paths {
            if wanted(res) {
                out.push(path_use(input, node, res, Some(index), &ranges)?);
            }
        }
        for (&node, &res) in &body.names {
            if wanted(res) {
                out.push(name_use(input, node, res, index)?);
            }
        }
    }
    out.sort_by_key(|u| {
        (
            u.span.file,
            u.span.range.start(),
            u.span.range.end(),
            u.segments,
        )
    });
    Ok(out)
}

fn path_use(
    input: &TypesInput<'_>,
    node: NodeId,
    res: Res,
    owner: Option<DefIndex>,
    ranges: &[(TextRange, DefIndex)],
) -> Result<PathUse, Ice> {
    let path = input
        .tree
        .node(node)
        .and_then(PathNode::cast)
        .ok_or_else(|| Ice::new("a resolved path is not a path node"))?;
    let segments: Vec<&str> = path.segments().map(AstToken::text).collect();
    let span = path.significant_span();
    let owner = owner.or_else(|| owner_of(ranges, span.range));
    Ok(PathUse {
        res,
        span,
        owner,
        first: segments
            .first()
            .and_then(|text| input.globals.names.lookup(text)),
        segments: segments.len(),
        text: segments.join("::"),
    })
}

fn name_use(
    input: &TypesInput<'_>,
    node: NodeId,
    res: Res,
    owner: DefIndex,
) -> Result<PathUse, Ice> {
    let node = input
        .tree
        .node(node)
        .ok_or_else(|| Ice::new("a resolved name is not in the tree"))?;
    let ident = Interpolation::cast(node)
        .and_then(Interpolation::root)
        .or_else(|| FieldInit::cast(node).and_then(FieldInit::last_name))
        .ok_or_else(|| Ice::new("a resolved name is neither an interpolation nor a field"))?;
    Ok(PathUse {
        res,
        span: ident.span(),
        owner: Some(owner),
        first: input.globals.names.lookup(ident.text()),
        segments: 1,
        text: ident.text().to_owned(),
    })
}

/// One reference of THIR to an item: from the body or entry of item
/// `owner` of the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ThirRef {
    pub owner: DefIndex,
    pub def: DefId,
}

/// Every item the module's THIR refers to, in THIR order: callees,
/// function values, constants, constructors in expressions and patterns,
/// fields' constructors, interfaces of `dyn` conversions, and every
/// function and interface of every dictionary (satisfying functions,
/// operators, interpolation, the entry's `Show`).
pub(super) fn thir_refs(thir: &thir::Module) -> Vec<ThirRef> {
    let mut out = Vec::new();
    for f in &thir.fns {
        let mut push = |def| {
            out.push(ThirRef {
                owner: f.def.index,
                def,
            });
        };
        if let Some(body) = &f.body {
            body_refs(body, &mut push);
        }
        if let Some(entry) = &f.entry {
            entry_refs(entry, &mut push);
        }
    }
    for c in &thir.consts {
        body_refs(&c.body, &mut |def| {
            out.push(ThirRef {
                owner: c.def.index,
                def,
            });
        });
    }
    for t in &thir.tests {
        let mut push = |def| {
            out.push(ThirRef {
                owner: t.def.index,
                def,
            });
        };
        body_refs(&t.body, &mut push);
        entry_refs(&t.entry, &mut push);
    }
    out
}

/// The uses of the dictionaries that interface calls on nominal types
/// checked and then dropped (D-1552). A call `I::f(x)` with `x` of a
/// nominal type calls the type's `f` directly, so THIR keeps only that
/// function, but the type must satisfy the whole interface that declares
/// `f` (§8.5), so the call uses every function of that interface's
/// dictionary, those of the interfaces it embeds included. A call is
/// found as the smallest call in the owner's THIR whose span holds the
/// written path and whose callee has the function's name.
///
/// # Errors
///
/// An [`Ice`] if an interface or type cannot be read.
pub(super) fn embedded_refs(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    thir: &thir::Module,
    paths: &[PathUse],
) -> Result<Vec<ThirRef>, Ice> {
    let read = |def| input.item(own, def).ok();
    // The written interface functions whose interface has other functions:
    // the only calls with something more to use.
    let mut calls: Vec<(DefIndex, Span, DefId, Name)> = Vec::new();
    for path in paths {
        let (Res::Def(f), Some(owner)) = (path.res, path.owner) else {
            continue;
        };
        let Some(item) = read(f) else {
            continue;
        };
        let (DefKind::InterfaceFn, Some(parent)) = (item.kind, item.parent) else {
            continue;
        };
        if cheby_iface::interface_fns(DefId::new(f.module, parent), &read)?.len() > 1 {
            calls.push((owner, path.span, f, item.name));
        }
    }
    let mut out = Vec::new();
    if calls.is_empty() {
        return Ok(out);
    }
    let bodies = thir
        .fns
        .iter()
        .filter_map(|f| Some((f.def.index, f.body.as_ref()?)))
        .chain(thir.consts.iter().map(|c| (c.def.index, &c.body)))
        .chain(thir.tests.iter().map(|t| (t.def.index, &t.body)));
    let no_generics = Generics::empty();
    for (owner, body) in bodies {
        let generics = match own.item(owner).map(|item| &item.sig) {
            Some(ItemSig::Fn(sig)) => &sig.generics,
            _ => &no_generics,
        };
        let cx = IfaceCx {
            input,
            own,
            generics,
            query: true,
        };
        for &(_, span, f, name) in calls.iter().filter(|c| c.0 == owner) {
            let Some(args) = called_args(body, span, name, &read) else {
                continue;
            };
            let tys: Vec<Ty> = args
                .iter()
                .map(|&a| body.expr(a).map_or(Ty::ERROR, |e| e.ty))
                .collect();
            if let Some(dict) = ifaces::iface_call_dict(&cx, f, &tys)? {
                dict_refs(&dict, &mut |def| out.push(ThirRef { owner, def }));
            }
        }
    }
    Ok(out)
}

/// The arguments of the smallest direct call in `body` whose span holds
/// `span` and whose callee is named `name`.
fn called_args<'b, 'i>(
    body: &'b thir::Body,
    span: Span,
    name: Name,
    read: &dyn Fn(DefId) -> Option<&'i IfaceItem>,
) -> Option<&'b [thir::ExprId]> {
    body.exprs
        .iter()
        .filter(|e| e.span.file == span.file && e.span.range.contains_range(span.range))
        .filter_map(|e| match &e.kind {
            ExprKind::Call {
                callee: Callee::Fn { def, .. },
                args,
            } if read(*def).is_some_and(|item| item.name == name) => {
                Some((e.span.range.len(), (&**args)))
            }
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Call { .. }
            | ExprKind::Block { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Case { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::Contracted { .. }
            | ExprKind::Refined { .. }
            | ExprKind::Error => None,
        })
        .min_by_key(|&(len, _)| len)
        .map(|(_, args)| args)
}

fn entry_refs(entry: &thir::EntryInfo, push: &mut dyn FnMut(DefId)) {
    if let thir::EntryInfo::Result {
        show: Some(dict), ..
    } = entry
    {
        dict_refs(dict, push);
    }
}

fn body_refs(body: &thir::Body, push: &mut dyn FnMut(DefId)) {
    for expr in &body.exprs {
        match &expr.kind {
            ExprKind::Call { callee, .. } => callee_refs(callee, push),
            ExprKind::Ctor { ctor, .. } | ExprKind::Record { ctor, .. } => push(*ctor),
            ExprKind::FnRef { def, dicts, .. } => {
                push(*def);
                for dict in dicts {
                    dict_refs(dict, push);
                }
            }
            ExprKind::ConstRef { def } => push(*def),
            ExprKind::Field { index_per_ctor, .. } => {
                for &(ctor, _) in index_per_ctor {
                    push(ctor);
                }
            }
            ExprKind::RecordUpdate { fields, .. } => {
                for step in fields.iter().flat_map(UpdateField::steps) {
                    for &(ctor, _) in step {
                        push(ctor);
                    }
                }
            }
            ExprKind::Binary { imp, .. } | ExprKind::Neg { imp, .. } => {
                if let OpImpl::Call(callee) = imp {
                    callee_refs(callee, push);
                }
            }
            ExprKind::Interpolate { parts } => {
                for part in parts {
                    if let InterpPart::Value {
                        show: Some(callee), ..
                    } = part
                    {
                        callee_refs(callee, push);
                    }
                }
            }
            ExprKind::DynCoerce { iface, dict, .. } => {
                push(*iface);
                dict_refs(dict, push);
            }
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::Block { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Case { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Not(_)
            | ExprKind::Panic { .. }
            | ExprKind::Contracted { .. }
            | ExprKind::Refined { .. }
            | ExprKind::Error => {}
        }
    }
    for (_, pat) in body.pats() {
        pat.walk(&mut |p| {
            if let PatKind::Ctor { ctor, .. } = &p.kind {
                push(*ctor);
            }
        });
    }
}

fn callee_refs(callee: &Callee, push: &mut dyn FnMut(DefId)) {
    match callee {
        Callee::Fn { def, dicts, .. } => {
            push(*def);
            for dict in dicts {
                dict_refs(dict, push);
            }
        }
        Callee::Ctor { ctor, .. } => push(*ctor),
        Callee::Iface { iface_fn, dict } => {
            push(*iface_fn);
            dict_refs(dict, push);
        }
        Callee::Dyn { iface_fn } => push(*iface_fn),
        Callee::Value(_) => {}
    }
}

fn dict_refs(dict: &Dict, push: &mut dyn FnMut(DefId)) {
    match dict {
        Dict::Impl { iface, fns, .. } => {
            push(*iface);
            for f in fns {
                push(f.def);
                for inner in &f.dicts {
                    dict_refs(inner, push);
                }
            }
        }
        Dict::Param { .. } => {}
        Dict::Embedded { of, iface } => {
            push(*iface);
            dict_refs(of, push);
        }
        Dict::Tuple { iface, elems, .. } => {
            push(*iface);
            for elem in elems {
                dict_refs(elem, push);
            }
        }
        Dict::Dyn { iface, .. } => push(*iface),
    }
}

/// The functions of module `module` that its types name as equality,
/// hashing and debug-printing hooks (D-342), each with the type: the type
/// uses them. With them go the constructors that its functions name.
pub(super) fn hook_refs(own: &ModuleInterface, module: ModuleId) -> Vec<ThirRef> {
    let mut out = Vec::new();
    for (index, item) in own.items.iter_enumerated() {
        // A function that names its constructor uses it: the calls that the
        // compiler puts in its place are in other modules (D-1599, D-1628).
        if let ItemSig::Fn(sig) = &item.sig {
            for name in [sig.initializer, sig.call_site].into_iter().flatten() {
                if let Some(f) = own.lookup(Namespace::Value, name) {
                    out.push(ThirRef {
                        owner: index,
                        def: DefId::new(module, f),
                    });
                }
            }
        }
        let ItemSig::Type(def) = &item.sig else {
            continue;
        };
        if matches!(def.kind, TypeDefKind::Builtin(_)) {
            continue;
        }
        let Some(hooks) = def.hooks else {
            continue;
        };
        for name in [hooks.equal, hooks.hash, hooks.debug] {
            if let Some(f) = own.lookup(Namespace::Value, name) {
                out.push(ThirRef {
                    owner: index,
                    def: DefId::new(module, f),
                });
            }
        }
    }
    out
}
