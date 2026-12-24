//! Signatures and bodies (B7): every path, binding and local, the
//! no-shadowing rule (E0044, §5.2.3, D-051, D-062), names bound twice in
//! one pattern (E0044, §6.2), alternatives that bind different names
//! (E0062, §6.7), and the opacity of constructors where they are used
//! (E0043, §4.3.4).

use cheby_diag::{Diagnostic, Span, TextRange, TextSize, codes};
use cheby_iface::{
    DefId, DefIndex, DefKind, Ice, InterfaceCheck, Name, Namespace, ParamIdx, Ty, TyInterner,
    TyKind, Vis,
};
use cheby_syntax::ast::{
    Arg, AstNode, AstToken, Block, CaseArmKind, ContractClause, CtorPatFields, Expr, FieldPatEntry,
    Ident, InterfaceRef, Item, ListItem, ListPatItem, Message, Param, Pat, PathNode, RecordEntry,
    RecordField, RetType, Stmt, StringPart, Type, TypeBody, TypeParamList, VariantFields,
};
use cheby_syntax::names::to_snake_case;
use cheby_syntax::{NodeId, SyntaxKind, SyntaxNode, SyntaxToken};
use rustc_hash::FxHashMap;

use crate::paths::{PathCx, PathShape};
use crate::{
    BodyRes, LocalDecl, LocalId, LocalKind, Res, ResolveInput, ResolvedModule, ScopeSource,
};

pub(crate) fn resolve_items(
    input: &ResolveInput<'_>,
    module: &mut ResolvedModule,
    diags: &mut Vec<Diagnostic>,
) -> Result<(), Ice> {
    let indexes: Vec<DefIndex> = module.items.indices().collect();
    // The checks that item collection made, by the clause they are of.
    let checks: FxHashMap<NodeId, DefIndex> = module
        .items
        .iter_enumerated()
        .filter(|(_, item)| item.kind == DefKind::Check)
        .map(|(check, item)| (item.node, check))
        .collect();
    for index in indexes {
        let item = module.items.try_get(index, "item")?;
        if item.parent.is_some() {
            continue;
        }
        // A contract's check has no source of its own: a function's
        // `requires` clauses are resolved with its body, and a type's
        // invariant and an alias's condition below, with the type or the
        // alias (D-2622, D-2675).
        if item.kind == DefKind::Check {
            continue;
        }
        let node = input
            .tree
            .node(item.node)
            .and_then(Item::cast)
            .ok_or_else(|| Ice::new("an item's node is not an item"))?;
        let outcome = resolve_item(input, module, node, diags)?;
        module.sig_paths.extend(outcome.sig_paths);
        if !outcome.generics.is_empty() {
            module.generics.insert(index, outcome.generics);
        }
        if let Some(body) = outcome.body {
            module.bodies.insert(index, body);
        }
        // A type's invariant and an alias's condition, with the type's or
        // the alias's parameters in scope (D-2622, D-2675).
        let clause = match node {
            Item::Type(t) => t.invariant().map(|c| {
                (
                    t.type_params(),
                    c.pattern(),
                    c.condition(),
                    c.message(),
                    c.syntax(),
                )
            }),
            Item::Alias(a) => a.refinement().map(|c| {
                (
                    a.type_params(),
                    c.pattern(),
                    c.condition(),
                    c.message(),
                    c.syntax(),
                )
            }),
            Item::Fn(_) | Item::Const(_) | Item::Interface(_) | Item::Test(_) => None,
        };
        if let Some((params, pat, cond, message, clause)) = clause
            && let Some(&check) = checks.get(&clause.id())
        {
            let mut cx = Cx::new(input, module, diags);
            cx.generics(params)?;
            cx.enter_body();
            cx.push_scope();
            cx.binding_clause(pat, cond, message, clause)?;
            cx.pop_scope(clause.text_range().end());
            let outcome = cx.finish(true, input);
            if !outcome.generics.is_empty() {
                module.generics.insert(check, outcome.generics);
            }
            if let Some(body) = outcome.body {
                module.bodies.insert(check, body);
            }
        }
    }
    refinement_checks(input, module, diags)?;
    interface_checks(input, module, diags)
}

/// The checks of the interface functions that carry `requires` or `ensures`
/// clauses or name a refined alias in their signatures (D-2526, D-2573,
/// D-2861): `<Interface>$<fn>$requires` for the `requires` clauses and the
/// refined aliases of the parameters, and `<Interface>$<fn>$ensures` for
/// the `ensures` clauses and the refined alias of the return type, each as
/// visible as the interface. The entries of the function packages built
/// where a type meets the interface call them (D-2576). The clauses are
/// resolved once, in the scope of the function's parameters, where `Self`
/// names the type that meets the interface, and both checks share the
/// resolution. Each parameter whose type may hold a function value to wrap
/// also gets `<Interface>$<fn>$wrap<i>`, and such a return type
/// `<Interface>$<fn>$wrap_result` (D-2903). They follow the module's other
/// items.
fn interface_checks(
    input: &ResolveInput<'_>,
    module: &mut ResolvedModule,
    diags: &mut Vec<Diagnostic>,
) -> Result<(), Ice> {
    let indexes: Vec<DefIndex> = module.items.indices().collect();
    for index in indexes {
        let item = module.items.try_get(index, "item")?.clone();
        if item.kind != DefKind::InterfaceFn {
            continue;
        }
        let Some(parent) = item.parent else {
            continue;
        };
        let iface = module.items.try_get(parent, "interface")?.clone();
        let Some(f) = input
            .tree
            .node(item.node)
            .and_then(cheby_syntax::ast::InterfaceFn::cast)
        else {
            continue;
        };
        let refined_params = f
            .params()
            .filter_map(Param::ty)
            .any(|ty| names_refined(input, module, ty, false, &mut Vec::new()));
        let refined_ret = f
            .ret_type()
            .and_then(RetType::ty)
            .is_some_and(|ty| names_refined(input, module, ty, false, &mut Vec::new()));
        let requires = refined_params
            || f.contract()
                .any(|clause| matches!(clause, ContractClause::Requires(_)));
        let ensures = refined_ret
            || f.contract()
                .any(|clause| matches!(clause, ContractClause::Ensures(_)));
        let mut checks = Vec::new();
        if requires {
            checks.push(InterfaceCheck::Requires);
        }
        if ensures {
            checks.push(InterfaceCheck::Ensures);
        }
        for (i, param) in (0_u32..).zip(f.params()) {
            if param.ty().is_some_and(|ty| may_wrap(input, module, ty)) {
                checks.push(InterfaceCheck::Wrap(i));
            }
        }
        if f.ret_type()
            .and_then(RetType::ty)
            .is_some_and(|ty| may_wrap(input, module, ty))
        {
            checks.push(InterfaceCheck::WrapResult);
        }
        if checks.is_empty() {
            continue;
        }
        let mut cx = Cx::new(input, module, diags);
        cx.in_interface = true;
        cx.enter_body();
        cx.push_scope();
        for param in f.params() {
            let local = match param.name() {
                Some(name) => cx.bind(name, LocalKind::Param, param.syntax().id())?,
                None => cx.placeholder_param(param)?,
            };
            cx.res.params.push(local);
        }
        cx.contract(f.contract())?;
        cx.pop_scope(f.syntax().text_range().end());
        let body = cx.finish(true, input).body.unwrap_or_default();
        let names = &input.globals.names;
        let owner = format!("{}${}", names.get(iface.name), names.get(item.name));
        for check in checks {
            let check = module.items.push(crate::ItemDef {
                name: names.intern(&crate::check_name(&owner, &check.keyword())),
                name_span: item.name_span,
                kind: DefKind::Check,
                vis: iface.vis,
                parent: None,
                node: item.node,
                attrs: crate::ItemAttrs {
                    targets: iface.attrs.targets,
                    ..crate::ItemAttrs::default()
                },
            })?;
            module.bodies.insert(check, body.clone());
        }
    }
    Ok(())
}

/// The checks that refined aliases add where a declaration writes them
/// (D-2523, D-2719), once every path of the signatures is resolved: a
/// function whose parameter types name a refined alias, directly or
/// through other aliases, gets the check of a `requires` clause,
/// `<fn>$requires`, with the `<fn>$checked` of D-2952, if its clauses did
/// not give it one, and a type whose field types name one gets the check of
/// every construction, `<Type>$invariant`, if its invariant did not give it
/// one. They follow the module's other items. An `@external` function without clauses gets
/// a body of its parameters alone, as one with clauses has (D-2622), when
/// a parameter type or its return type names one, inside a function type
/// too (D-2769, D-2899).
fn refinement_checks(
    input: &ResolveInput<'_>,
    module: &mut ResolvedModule,
    diags: &mut Vec<Diagnostic>,
) -> Result<(), Ice> {
    let indexes: Vec<DefIndex> = module.items.indices().collect();
    for index in indexes {
        let item = module.items.try_get(index, "item")?.clone();
        if item.parent.is_some() || !matches!(item.kind, DefKind::Fn | DefKind::Type) {
            continue;
        }
        let Some(node) = input.tree.node(item.node).and_then(Item::cast) else {
            continue;
        };
        let (keywords, vis): (&[&str], _) = match node {
            Item::Fn(f) => {
                let has_requires = f
                    .contract()
                    .any(|clause| matches!(clause, ContractClause::Requires(_)));
                let refined_params = f
                    .params()
                    .filter_map(Param::ty)
                    .any(|ty| names_refined(input, module, ty, false, &mut Vec::new()));
                // The result of an `@external` function is checked against
                // the refined aliases of its return type, in a body of its
                // parameters (D-2769, D-2772), and the function values of its
                // arguments and of its result are wrapped there (D-2820,
                // D-2899).
                let refined_external = f.body().is_none()
                    && f.params()
                        .filter_map(Param::ty)
                        .chain(f.ret_type().and_then(RetType::ty))
                        .any(|ty| names_refined(input, module, ty, true, &mut Vec::new()));
                if (refined_params || refined_external) && !module.bodies.contains_key(&index) {
                    let mut cx = Cx::new(input, module, diags);
                    cx.enter_body();
                    cx.push_scope();
                    for param in f.params() {
                        let local = match param.name() {
                            Some(name) => cx.bind(name, LocalKind::Param, param.syntax().id())?,
                            None => cx.placeholder_param(param)?,
                        };
                        cx.res.params.push(local);
                    }
                    cx.pop_scope(f.syntax().text_range().end());
                    if let Some(body) = cx.finish(true, input).body {
                        module.bodies.insert(index, body);
                    }
                }
                if has_requires || !refined_params {
                    continue;
                }
                (crate::items::clause_checks(input.package), item.vis)
            }
            Item::Type(t) => {
                if t.invariant().is_some() || t.body().is_none() {
                    continue;
                }
                let fields: Vec<Type<'_>> = match t.body() {
                    Some(TypeBody::Variants(list)) => list
                        .variants()
                        .flat_map(|variant| match variant.fields() {
                            Some(VariantFields::Positional(fields)) => fields.types().collect(),
                            Some(VariantFields::Record(fields)) => {
                                fields.fields().filter_map(RecordField::ty).collect()
                            }
                            None => Vec::new(),
                        })
                        .collect(),
                    Some(TypeBody::Record(fields)) => {
                        fields.fields().filter_map(RecordField::ty).collect()
                    }
                    None => Vec::new(),
                };
                if !fields
                    .into_iter()
                    .any(|ty| names_refined(input, module, ty, false, &mut Vec::new()))
                {
                    continue;
                }
                // Private to the package unless the type is `exposed`, as an
                // invariant's check is (D-2337, D-2622).
                let vis = if item.vis == Vis::Pub && !t.is_exposed() {
                    Vis::Package
                } else {
                    item.vis
                };
                (&["invariant"], vis)
            }
            Item::Const(_) | Item::Alias(_) | Item::Interface(_) | Item::Test(_) => continue,
        };
        push_checks(input, module, &item, keywords, vis)?;
    }
    Ok(())
}

/// The checks named by `keywords` of the function or type `item`, after the
/// module's other items.
fn push_checks(
    input: &ResolveInput<'_>,
    module: &mut ResolvedModule,
    item: &crate::ItemDef,
    keywords: &[&str],
    vis: Vis,
) -> Result<(), Ice> {
    for &keyword in keywords {
        let name = input.globals.names.intern(&crate::check_name(
            input.globals.names.get(item.name),
            keyword,
        ));
        let check = module.items.push(crate::ItemDef {
            name,
            name_span: item.name_span,
            kind: DefKind::Check,
            vis,
            parent: None,
            node: item.node,
            attrs: crate::ItemAttrs {
                targets: item.attrs.targets,
                ..crate::ItemAttrs::default()
            },
        })?;
        if keyword == "invariant" {
            module.bodies.insert(check, BodyRes::default());
        }
    }
    Ok(())
}

/// Whether the written type `ty` names a refined alias, directly or
/// through other aliases (D-2523): outside its function types, whose
/// refined aliases a wrapper checks, unless `in_fns` (D-2820). `seen`
/// holds this module's aliases already walked, which also stops a cycle,
/// reported elsewhere.
fn names_refined(
    input: &ResolveInput<'_>,
    module: &ResolvedModule,
    ty: Type<'_>,
    in_fns: bool,
    seen: &mut Vec<DefIndex>,
) -> bool {
    let root = ty.syntax().id();
    for node in ty.syntax().descendants() {
        if node.kind() != SyntaxKind::PATH {
            continue;
        }
        // A function type's refined aliases are checked by a wrapper, and
        // a `dyn` value's by the calls through it (D-2525, D-2526).
        let mut up = node.parent();
        let mut inside_fn = false;
        while let Some(parent) = up {
            inside_fn |= parent.kind() == SyntaxKind::DYN_TYPE
                || (!in_fns && parent.kind() == SyntaxKind::FN_TYPE);
            if parent.id() == root {
                break;
            }
            up = parent.parent();
        }
        if inside_fn {
            continue;
        }
        let Some(Res::Def(def)) = module.sig_paths.get(&node.id()).copied() else {
            continue;
        };
        if def.module == input.module {
            let Some(item) = module.items.get(def.index) else {
                continue;
            };
            if item.kind != DefKind::Alias || seen.contains(&def.index) {
                continue;
            }
            seen.push(def.index);
            let Some(Item::Alias(decl)) = input.tree.node(item.node).and_then(Item::cast) else {
                continue;
            };
            if decl.refinement().is_some()
                || decl
                    .ty()
                    .is_some_and(|inner| names_refined(input, module, inner, in_fns, seen))
            {
                return true;
            }
        } else if let Some(cheby_iface::IfaceItem {
            sig: cheby_iface::ItemSig::Alias(alias),
            ..
        }) = input.deps.item(def)
            && (alias.refinement.is_some()
                || alias.shape.as_ref().is_some_and(|shape| {
                    shape.checks_value() || (in_fns && shape.wraps_functions())
                }))
        {
            return true;
        }
    }
    false
}

/// Whether a value of the written type `ty` of an interface function's
/// signature may hold a function value to wrap (D-2903): the type names a
/// refined alias, and it holds a function type, each directly or through an
/// alias. The alias may stand elsewhere, as in `(Port, fn(Int) -> Int)`: the
/// checker, which knows the shape, then leaves the item unused.
fn may_wrap(input: &ResolveInput<'_>, module: &ResolvedModule, ty: Type<'_>) -> bool {
    names_refined(input, module, ty, true, &mut Vec::new())
        && names_fn_type(input, module, ty, &mut Vec::new())
}

/// Whether the written type `ty` holds a function type, directly or through
/// aliases. `seen` is as in [`names_refined`].
fn names_fn_type(
    input: &ResolveInput<'_>,
    module: &ResolvedModule,
    ty: Type<'_>,
    seen: &mut Vec<DefIndex>,
) -> bool {
    for node in ty.syntax().descendants() {
        if node.kind() == SyntaxKind::FN_TYPE {
            return true;
        }
        if node.kind() != SyntaxKind::PATH {
            continue;
        }
        let Some(Res::Def(def)) = module.sig_paths.get(&node.id()).copied() else {
            continue;
        };
        if def.module == input.module {
            let Some(item) = module.items.get(def.index) else {
                continue;
            };
            if item.kind != DefKind::Alias || seen.contains(&def.index) {
                continue;
            }
            seen.push(def.index);
            if let Some(Item::Alias(decl)) = input.tree.node(item.node).and_then(Item::cast)
                && decl
                    .ty()
                    .is_some_and(|inner| names_fn_type(input, module, inner, seen))
            {
                return true;
            }
        } else if let Some(cheby_iface::IfaceItem {
            sig: cheby_iface::ItemSig::Alias(alias),
            ..
        }) = input.deps.item(def)
            && holds_fn(&input.globals.types, alias.target)
        {
            return true;
        }
    }
    false
}

/// Whether the type `ty` holds a function type.
fn holds_fn(types: &TyInterner, ty: Ty) -> bool {
    let mut stack = vec![ty];
    while let Some(ty) = stack.pop() {
        match types.kind(ty) {
            TyKind::Fn { .. } => return true,
            TyKind::Named { args, .. } | TyKind::Dyn { args, .. } | TyKind::Tuple(args) => {
                stack.extend(args.iter().copied());
            }
            TyKind::Param(_) | TyKind::Error | TyKind::Never => {}
        }
    }
    false
}

struct Outcome {
    sig_paths: FxHashMap<NodeId, Res>,
    generics: Vec<(Name, ParamIdx)>,
    body: Option<BodyRes>,
}

#[expect(clippy::too_many_lines, reason = "one arm per item kind")]
fn resolve_item(
    input: &ResolveInput<'_>,
    module: &ResolvedModule,
    item: Item<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Result<Outcome, Ice> {
    let mut cx = Cx::new(input, module, diags);
    let mut has_body = false;
    match item {
        Item::Fn(f) => {
            cx.generics(f.type_params())?;
            for param in f.params() {
                if let Some(ty) = param.ty() {
                    cx.ty(ty)?;
                }
            }
            cx.ret(f.ret_type())?;
            // A function's clauses are resolved with its body, in the
            // scope of its parameters; an `@external` function with
            // clauses has a body of clauses alone (D-2337, D-2622).
            let has_contract = f.contract().next().is_some();
            if f.body().is_some() || has_contract {
                has_body = true;
                cx.enter_body();
                cx.push_scope();
                for param in f.params() {
                    let local = match param.name() {
                        Some(name) => cx.bind(name, LocalKind::Param, param.syntax().id())?,
                        None => cx.placeholder_param(param)?,
                    };
                    cx.res.params.push(local);
                }
                cx.contract(f.contract())?;
                match f.body() {
                    Some(body) => {
                        cx.block_contents(body)?;
                        cx.pop_scope(block_end(body));
                    }
                    None => cx.pop_scope(f.syntax().text_range().end()),
                }
            }
        }
        Item::Const(c) => {
            if let Some(ty) = c.ty() {
                cx.ty(ty)?;
            }
            if let Some(value) = c.value() {
                has_body = true;
                cx.enter_body();
                cx.push_scope();
                cx.expr(value)?;
                cx.pop_scope(settled_end(value.syntax(), true));
            }
        }
        Item::Test(t) => {
            if let Some(body) = t.body() {
                has_body = true;
                cx.enter_body();
                cx.push_scope();
                cx.block_contents(body)?;
                cx.pop_scope(block_end(body));
            }
        }
        Item::Type(t) => {
            cx.generics(t.type_params())?;
            match t.body() {
                Some(TypeBody::Variants(list)) => {
                    for variant in list.variants() {
                        match variant.fields() {
                            Some(VariantFields::Positional(fields)) => {
                                for ty in fields.types() {
                                    cx.ty(ty)?;
                                }
                            }
                            Some(VariantFields::Record(fields)) => {
                                for field in fields.fields() {
                                    if let Some(ty) = field.ty() {
                                        cx.ty(ty)?;
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                }
                Some(TypeBody::Record(fields)) => {
                    for field in fields.fields() {
                        if let Some(ty) = field.ty() {
                            cx.ty(ty)?;
                        }
                    }
                }
                None => {}
            }
        }
        Item::Alias(a) => {
            cx.generics(a.type_params())?;
            if let Some(ty) = a.ty() {
                cx.ty(ty)?;
            }
        }
        Item::Interface(i) => {
            cx.in_interface = true;
            if let Some(bounds) = i.bounds() {
                for iface in bounds.interfaces() {
                    cx.interface_ref(iface)?;
                }
            }
            for f in i.fns() {
                for ty in f.params().filter_map(Param::ty) {
                    cx.ty(ty)?;
                }
                cx.ret(f.ret_type())?;
            }
        }
    }
    Ok(cx.finish(has_body, input))
}

/// A clause whose names other languages write in another way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Clause {
    /// `requires` or `decreases`, which hold before the call.
    Before,
    /// `ensures` or an invariant, whose pattern names the value.
    Named,
}

impl Clause {
    /// The help for `old` or `result` where neither is a name in scope
    /// (D-3084).
    fn help(self, name: &str) -> Option<&'static str> {
        match (name, self) {
            ("old", _) => Some(
                "Cheby has no `old`: no value changes, so a parameter is still what the caller \
                 gave",
            ),
            ("result", Self::Before) => Some(
                "nothing has returned here; state it of the result, as in \
                 `ensures result => result >= 0`",
            ),
            ("result", Self::Named) => {
                Some("the pattern before `=>` names the value, and it has another name here")
            }
            _ => None,
        }
    }
}

struct Cx<'a, 'd> {
    paths: PathCx<'a>,
    diags: &'d mut Vec<Diagnostic>,
    res: BodyRes,
    /// Innermost last.
    scopes: Vec<Vec<(Name, LocalId)>>,
    /// The bindings of each name in `scopes`, innermost last, so a lookup
    /// does not scan every scope.
    in_scope: FxHashMap<Name, Vec<LocalId>>,
    generics: Vec<(Name, ParamIdx)>,
    in_interface: bool,
    sig_paths: FxHashMap<NodeId, Res>,
    /// Whether types go to `sig_paths` rather than the body's paths.
    in_sig: bool,
    /// The local functions of the enclosing blocks that are not declared
    /// yet, for the note on a use before the declaration (D-110).
    later_fns: Vec<(Name, Span)>,
    /// While the parameters of a local function or a closure are bound:
    /// what they belong to, and the index of their scope, so E0044 can
    /// tell a clash with a binding from around it.
    binding_params: Option<(&'static str, usize)>,
    /// The kind of clause that is being resolved, for the helps on `old`
    /// and `result` (D-3084).
    clause: Option<Clause>,
    /// Where the names of the current `let`, `use` or `let guard` become
    /// visible. `None` elsewhere: a name is visible from its own end.
    visible_from: Option<TextSize>,
    /// The number of diagnostics before the body: those after it are the
    /// body's, for [`BodyRes::errored`] (D-494).
    body_from: usize,
}

/// Where the scope of `block`'s names ends: at its `}`, or, with none,
/// where [`after_open`] says.
fn block_end(block: Block<'_>) -> TextSize {
    let node = block.syntax();
    node.first_token_of_kind(SyntaxKind::R_BRACE)
        .map_or_else(|| after_open(node), |brace| brace.text_range().start())
}

/// Where `node` really ends. If it is `complete` and closes all it opens,
/// that is past the spaces after it, since a cursor there is still on its
/// line: the next token that is not a space, or [`TextSize::MAX`] at the
/// end of the file. Otherwise a cursor in the text after it is still inside
/// it, so it ends where [`after_open`] says.
fn settled_end(node: SyntaxNode<'_>, complete: bool) -> TextSize {
    if complete && !ends_open(node) {
        std::iter::successors(node.last_token(), |token| token.next_token())
            .skip(1)
            .find(|token| token.kind() != SyntaxKind::WHITESPACE)
            .map_or(TextSize::MAX, |token| token.text_range().start())
    } else {
        after_open(node)
    }
}

/// The first offset past text that `node` left open: the start of the next
/// significant token, or [`TextSize::MAX`] at the end of the file, since a
/// cursor after the last token of an unclosed block is outside every node.
fn after_open(node: SyntaxNode<'_>) -> TextSize {
    std::iter::successors(node.last_token(), |token| token.next_token())
        .skip(1)
        .find(is_significant)
        .map_or(TextSize::MAX, |token| token.text_range().start())
}

/// Whether `token` is neither trivia nor a line break.
fn is_significant(token: &SyntaxToken<'_>) -> bool {
    !token.kind().is_trivia() && token.kind() != SyntaxKind::NEWLINE
}

/// Whether `node` ends in a missing operand, or its last token is inside a
/// delimiter that a descendant of `node` opened and never closed. An
/// operator, a `.` or an `as` as the last token waits for what follows it.
/// Otherwise nothing follows that token in `node`, so every delimited node
/// around it is open, except its own parent when the token is that parent's
/// closer.
fn ends_open(node: SyntaxNode<'_>) -> bool {
    let Some(last) = node.tokens().rev().find(is_significant) else {
        return false;
    };
    let unfinished = last.kind() == SyntaxKind::DOT
        || last.parent().is_some_and(|parent| {
            matches!(
                parent.kind(),
                SyntaxKind::BIN_EXPR | SyntaxKind::PREFIX_EXPR | SyntaxKind::MESSAGE
            )
        });
    if unfinished {
        return true;
    }
    let closes_parent = matches!(
        last.kind(),
        SyntaxKind::R_BRACE | SyntaxKind::R_PAREN | SyntaxKind::R_BRACK
    );
    last.parent()
        .into_iter()
        .flat_map(SyntaxNode::ancestors)
        .take_while(|ancestor| ancestor.id() != node.id())
        .skip(usize::from(closes_parent))
        .any(|ancestor| {
            [
                SyntaxKind::L_BRACE,
                SyntaxKind::L_PAREN,
                SyntaxKind::L_BRACK,
            ]
            .into_iter()
            .any(|open| ancestor.first_token_of_kind(open).is_some())
        })
}

/// The names bound so far by one pattern, or by the patterns of one `case`
/// arm, closure, local function or `use` (§6.2, §6.7).
#[derive(Default)]
struct PatState {
    /// Every name bound, across alternatives, with its local: a name bound
    /// in several alternatives is one local.
    shared: FxHashMap<Name, LocalId>,
    /// The names bound on the current path through the alternatives, with
    /// where.
    current: Vec<(Name, Span)>,
}

impl<'a, 'd> Cx<'a, 'd> {
    fn new(
        input: &'a ResolveInput<'a>,
        module: &'a ResolvedModule,
        diags: &'d mut Vec<Diagnostic>,
    ) -> Self {
        Cx {
            paths: PathCx {
                input,
                items: &module.items,
                scope: &module.scope,
            },
            diags,
            res: BodyRes::default(),
            scopes: Vec::new(),
            in_scope: FxHashMap::default(),
            generics: Vec::new(),
            in_interface: false,
            sig_paths: FxHashMap::default(),
            in_sig: true,
            later_fns: Vec::new(),
            binding_params: None,
            clause: None,
            visible_from: None,
            body_from: 0,
        }
    }

    /// What resolving one item gave, with its body when it has one.
    fn finish(mut self, has_body: bool, input: &ResolveInput<'_>) -> Outcome {
        let sig_paths = std::mem::take(&mut self.sig_paths);
        let generics = std::mem::take(&mut self.generics);
        // Only an error a REPL entry keeps counts: E0044 against a session
        // name is dropped there (D-193). In a module, every error of the
        // body is kept, since its primary and secondary spans are in its
        // file.
        let file = input.tree.file();
        self.res.errored = self
            .diags
            .iter()
            .skip(self.body_from)
            .any(|d| d.is_error() && crate::repl::keep_entry_diagnostic(d, file));
        let body = has_body.then(|| std::mem::take(&mut self.res));
        Outcome {
            sig_paths,
            generics,
            body,
        }
    }
}

impl Cx<'_, '_> {
    fn intern(&self, text: &str) -> Name {
        self.paths.input.globals.names.intern(text)
    }

    fn text(&self, name: Name) -> &'static str {
        self.paths.input.globals.names.get(name)
    }

    /// Ends the signature: what follows is the item's body.
    fn enter_body(&mut self) {
        self.in_sig = false;
        self.body_from = self.diags.len();
    }

    fn generics(&mut self, list: Option<TypeParamList<'_>>) -> Result<(), Ice> {
        let Some(list) = list else { return Ok(()) };
        let params: Vec<_> = list.params().collect();
        let mut first: Vec<(Name, Span)> = Vec::new();
        for (n, param) in (0_u32..).zip(&params) {
            let Some(name) = param.name() else { continue };
            let interned = self.intern(name.text());
            if let Some(&(_, earlier)) = first.iter().find(|(g, _)| *g == interned) {
                self.diags.push(
                    Diagnostic::new(
                        codes::DUPLICATE_NAME,
                        format!("the type parameter `{}` is declared twice", name.text()),
                    )
                    .with_primary(name.span(), "declared again here")
                    .with_secondary(earlier, "first declared here"),
                );
                continue;
            }
            first.push((interned, name.span()));
            self.generics.push((interned, ParamIdx::from_u32(n)));
        }
        for param in params {
            if let Some(bounds) = param.bounds() {
                for iface in bounds.interfaces() {
                    self.interface_ref(iface)?;
                }
            }
        }
        Ok(())
    }

    fn record_path(&mut self, path: PathNode<'_>, res: Res) {
        let id = path.syntax().id();
        if self.in_sig {
            self.sig_paths.insert(id, res);
        } else {
            self.res.paths.insert(id, res);
        }
    }

    fn ret(&mut self, ret: Option<RetType<'_>>) -> Result<(), Ice> {
        match ret.and_then(RetType::ty) {
            Some(ty) => self.ty(ty),
            None => Ok(()),
        }
    }

    fn ty(&mut self, ty: Type<'_>) -> Result<(), Ice> {
        match ty {
            Type::Path(path_ty) => {
                if let Some(path) = path_ty.path() {
                    let res = self.paths.type_path(
                        path,
                        &self.generics,
                        self.in_interface,
                        self.diags,
                    )?;
                    self.record_path(path, res);
                }
                if let Some(args) = path_ty.type_args() {
                    for arg in args.types() {
                        self.ty(arg)?;
                    }
                }
            }
            Type::Tuple(tuple) => {
                for elem in tuple.elements() {
                    self.ty(elem)?;
                }
            }
            Type::Fn(f) => {
                if let Some(list) = f.param_types() {
                    for param in list.types() {
                        self.ty(param)?;
                    }
                }
                self.ret(f.ret_type())?;
            }
            Type::Dyn(d) => {
                if let Some(iface) = d.interface() {
                    self.interface_ref(iface)?;
                }
            }
        }
        Ok(())
    }

    fn interface_ref(&mut self, iface: InterfaceRef<'_>) -> Result<(), Ice> {
        if let Some(path) = iface.path() {
            let res = self
                .paths
                .type_path(path, &self.generics, self.in_interface, self.diags)?;
            self.record_path(path, res);
        }
        if let Some(args) = iface.type_args() {
            for arg in args.types() {
                self.ty(arg)?;
            }
        }
        Ok(())
    }

    // ---- bindings -----------------------------------------------------

    fn lookup_local(&self, name: Name) -> Option<LocalId> {
        self.in_scope
            .get(&name)
            .and_then(|stack| stack.last())
            .copied()
    }

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    /// Leaves the innermost scope, whose names stay visible up to `end`.
    fn pop_scope(&mut self, end: TextSize) {
        for (name, local) in self.scopes.pop().unwrap_or_default().into_iter().rev() {
            if let Some(decl) = self.res.locals.get_mut(local) {
                let start = decl.scope.start();
                decl.scope = TextRange::new(start, end.max(start));
            }
            if let Some(stack) = self.in_scope.get_mut(&name) {
                stack.pop();
                if stack.is_empty() {
                    self.in_scope.remove(&name);
                }
            }
        }
    }

    /// Binds `name` in the innermost scope, reporting E0044 if it is
    /// already in scope.
    fn bind(&mut self, name: Ident<'_>, kind: LocalKind, node: NodeId) -> Result<LocalId, Ice> {
        let interned = self.intern(name.text());
        let span = name.span();
        self.check_shadowing(interned, span)?;
        let start = self.visible_from.unwrap_or_else(|| span.range.end());
        let local = self.res.locals.push(LocalDecl {
            name: interned,
            span,
            kind,
            scope: TextRange::empty(start),
        })?;
        self.scopes
            .last_mut()
            .ok_or_else(|| Ice::new("binding outside any scope"))?
            .push((interned, local));
        self.in_scope.entry(interned).or_default().push(local);
        self.res.bindings.insert(node, local);
        Ok(local)
    }

    /// A local for a parameter of a top-level function that is not a plain
    /// name. Phase A rejects that (E0021 or a grammar error), so only a
    /// tolerant run gets here, and this keeps the positions of the
    /// signature, which counts every parameter. Its `_` keeps W0002 quiet
    /// (§2.3), and its empty scope keeps it from every query. The names
    /// inside the pattern stay unbound, since no pattern is checked for
    /// them.
    fn placeholder_param(&mut self, param: Param<'_>) -> Result<LocalId, Ice> {
        let name = self.intern("_param");
        let span = param.significant_span();
        self.res.locals.push(LocalDecl {
            name,
            span,
            kind: LocalKind::Param,
            scope: TextRange::empty(span.range.end()),
        })
    }

    fn check_shadowing(&mut self, name: Name, span: Span) -> Result<(), Ice> {
        let text = self.text(name);
        // A parameter of a local function or a closure that reuses a name
        // from around it: the usual clash of a recursive helper (§5.2.3).
        let mut param_owner = None;
        let earlier = if let Some(local) = self.lookup_local(name) {
            if let Some((owner, depth)) = self.binding_params
                && self
                    .scopes
                    .get(..depth)
                    .is_some_and(|outer| outer.iter().flatten().any(|&(_, l)| l == local))
            {
                param_owner = Some(owner);
            }
            let decl = self.res.locals.try_get(local, "local")?;
            Some((
                decl.span,
                format!("`{text}` is already bound"),
                "first bound here",
            ))
        } else {
            match self.paths.scope.get(Namespace::Value, name) {
                Some(entry) => match (entry.source, entry.res) {
                    (ScopeSource::Import(_), Res::Module(_)) => Some((
                        entry.span.unwrap_or(span),
                        format!("`{text}` is the name of an imported module"),
                        "imported here",
                    )),
                    (ScopeSource::Import(_), _) => Some((
                        entry.span.unwrap_or(span),
                        format!("`{text}` is imported into this module"),
                        "imported here",
                    )),
                    (ScopeSource::Item, _) => {
                        let kind = self
                            .paths
                            .items
                            .iter()
                            .find(|item| {
                                item.name == name
                                    && item.parent.is_none()
                                    && item.kind.namespace() == Some(Namespace::Value)
                            })
                            .map(|item| item.kind);
                        match kind {
                            Some(DefKind::Fn | DefKind::Const) => Some((
                                entry.span.unwrap_or(span),
                                format!(
                                    "`{text}` is the name of a {} in this module",
                                    kind.map_or("function", DefKind::describe)
                                ),
                                "declared here",
                            )),
                            _ => None,
                        }
                    }
                    _ => None,
                },
                None => None,
            }
        };
        if let Some((first, message, label)) = earlier {
            // The name suggested is in snake case, as E0006 wants it and as
            // the language server's fix writes it: `myVal` gets `my_val_2`
            // (D-1756).
            let snake = to_snake_case(text);
            let help = match param_owner {
                Some(owner) => format!(
                    "the parameters of a {owner} cannot reuse a name from around it (§5.2.3); \
                     rename this parameter, or rename the outer `{text}`, for example to \
                     `initial_{snake}`"
                ),
                None => format!(
                    "give this binding a new name, such as `{snake}_2`; names cannot be \
                     shadowed (§5.2.3)"
                ),
            };
            self.diags.push(
                Diagnostic::new(codes::SHADOWED_NAME, message)
                    .with_primary(span, "bound again here")
                    .with_secondary(first, label)
                    .with_help(help),
            );
        }
        Ok(())
    }

    // ---- statements and expressions -------------------------------------

    fn block(&mut self, block: Block<'_>) -> Result<(), Ice> {
        self.push_scope();
        let result = self.block_contents(block);
        self.pop_scope(block_end(block));
        result
    }

    /// The statements of a block, in the current scope.
    fn block_contents(&mut self, block: Block<'_>) -> Result<(), Ice> {
        let outer = self.later_fns.len();
        for stmt in block.stmts() {
            if let Stmt::LocalFn(f) = stmt
                && let Some(name) = f.name()
            {
                let interned = self.intern(name.text());
                self.later_fns.push((interned, name.span()));
            }
        }
        let result = block.stmts().try_for_each(|stmt| self.stmt(stmt));
        self.later_fns.truncate(outer);
        result
    }

    fn stmt(&mut self, stmt: Stmt<'_>) -> Result<(), Ice> {
        match stmt {
            Stmt::Let(s) => {
                if let Some(value) = s.value() {
                    self.expr(value)?;
                }
                if let Some(ty) = s.ty() {
                    self.ty(ty)?;
                }
                if let Some(message) = s.message().and_then(Message::value) {
                    self.expr(message)?;
                }
                if let Some(pat) = s.pattern() {
                    self.visible_from = Some(settled_end(s.syntax(), s.value().is_some()));
                    self.pat(pat, LocalKind::Let, &mut PatState::default())?;
                    self.visible_from = None;
                }
            }
            Stmt::Use(s) => {
                if let Some(value) = s.value() {
                    self.expr(value)?;
                }
                let mut state = PatState::default();
                self.visible_from = Some(settled_end(s.syntax(), s.value().is_some()));
                for binder in s.binders() {
                    if let Some(ty) = binder.ty() {
                        self.ty(ty)?;
                    }
                    if let Some(pat) = binder.pattern() {
                        self.pat(pat, LocalKind::UseBinder, &mut state)?;
                    }
                }
                self.visible_from = None;
            }
            Stmt::Guard(s) => {
                if let Some(value) = s.value() {
                    self.expr(value)?;
                }
                if let Some(ty) = s.ty() {
                    self.ty(ty)?;
                }
                // Before the pattern, whose names are bound only in the
                // rest of the block (§5.18).
                if let Some(block) = s.else_block() {
                    self.block(block)?;
                }
                if let Some(pat) = s.pattern() {
                    self.visible_from = Some(settled_end(s.syntax(), s.value().is_some()));
                    self.pat(pat, LocalKind::Let, &mut PatState::default())?;
                    self.visible_from = None;
                }
            }
            Stmt::Assert(s) => {
                if let Some(cond) = s.condition() {
                    self.expr(cond)?;
                }
                if let Some(message) = s.message().and_then(Message::value) {
                    self.expr(message)?;
                }
            }
            Stmt::LocalFn(f) => {
                if let Some(name) = f.name() {
                    // In scope from here on, and inside its own body
                    // (D-110).
                    let span = name.span();
                    if let Some(pos) = self.later_fns.iter().rposition(|&(_, s)| s == span) {
                        self.later_fns.remove(pos);
                    }
                    self.bind(name, LocalKind::LocalFn, f.syntax().id())?;
                }
                self.push_scope();
                self.params(f.params(), "local `fn`")?;
                self.ret(f.ret_type())?;
                self.contract(f.contract())?;
                if let Some(body) = f.body() {
                    self.block_contents(body)?;
                }
                self.pop_scope(f.body().map_or_else(|| after_open(f.syntax()), block_end));
            }
            Stmt::Expr(e) => self.expr(e)?,
        }
        Ok(())
    }

    /// The clauses of a function's contract (§4.2.2), in the scope of its
    /// parameters: a `requires` clause's condition and message and a
    /// `decreases` clause's measure, and an `ensures` clause's pattern in
    /// a scope of its own that its condition and message see (D-2329,
    /// D-2337). An invariant here was reported by the parser (D-2583), and
    /// is resolved as an `ensures` clause is.
    fn contract<'t>(
        &mut self,
        clauses: impl Iterator<Item = ContractClause<'t>>,
    ) -> Result<(), Ice> {
        for clause in clauses {
            self.clause = Some(Clause::Before);
            match clause {
                ContractClause::Requires(c) => {
                    if let Some(cond) = c.condition() {
                        self.expr(cond)?;
                    }
                    if let Some(message) = c.message().and_then(Message::value) {
                        self.expr(message)?;
                    }
                }
                ContractClause::Decreases(c) => {
                    if let Some(measure) = c.measure() {
                        self.expr(measure)?;
                    }
                }
                ContractClause::Ensures(c) => {
                    self.binding_clause(c.pattern(), c.condition(), c.message(), c.syntax())?;
                }
                ContractClause::Invariant(c) => {
                    self.binding_clause(c.pattern(), c.condition(), c.message(), c.syntax())?;
                }
            }
        }
        self.clause = None;
        Ok(())
    }

    /// An `ensures` clause or an invariant: its pattern binds names that
    /// its condition and message see, up to the end of `node`, the clause.
    fn binding_clause(
        &mut self,
        pat: Option<Pat<'_>>,
        cond: Option<Expr<'_>>,
        message: Option<Message<'_>>,
        node: SyntaxNode<'_>,
    ) -> Result<(), Ice> {
        self.push_scope();
        self.clause = Some(Clause::Named);
        if let Some(pat) = pat {
            self.pat(pat, LocalKind::Let, &mut PatState::default())?;
        }
        if let Some(cond) = cond {
            self.expr(cond)?;
        }
        if let Some(message) = message.and_then(Message::value) {
            self.expr(message)?;
        }
        self.clause = None;
        self.pop_scope(node.text_range().end());
        Ok(())
    }

    /// Closure and local-function parameters: irrefutable patterns with
    /// optional types (D-242). A name bound twice among them is E0044.
    /// `owner` names what the parameters belong to, for E0044's help.
    fn params<'t>(
        &mut self,
        params: impl Iterator<Item = Param<'t>>,
        owner: &'static str,
    ) -> Result<(), Ice> {
        let outer = self
            .binding_params
            .replace((owner, self.scopes.len().saturating_sub(1)));
        let mut state = PatState::default();
        let result = params.into_iter().try_for_each(|param| {
            if let Some(ty) = param.ty() {
                self.ty(ty)?;
            }
            if let Some(pat) = param.pattern() {
                self.pat(pat, LocalKind::ClosureParam, &mut state)?;
            }
            Ok(())
        });
        self.binding_params = outer;
        result
    }

    #[expect(clippy::too_many_lines, reason = "one arm per expression kind")]
    fn expr(&mut self, expr: Expr<'_>) -> Result<(), Ice> {
        match expr {
            Expr::Literal(_) | Expr::Hole(_) => {}
            Expr::String(s) => {
                for part in s.parts() {
                    if let StringPart::Interpolation(interp) = part
                        && let Some(root) = interp.root()
                    {
                        let res = self.name_ref(root)?;
                        self.res.names.insert(interp.syntax().id(), res);
                    }
                }
            }
            Expr::Path(p) => {
                if let Some(args) = p.type_args() {
                    for arg in args.types() {
                        self.ty(arg)?;
                    }
                }
                if let Some(path) = p.path() {
                    let res = self.value_path(path)?;
                    self.record_path(path, res);
                }
            }
            Expr::Record(r) => {
                // A record update names the type, a construction the
                // constructor (§5.11). Either needs the type's structure
                // to be visible here (§4.3.4).
                if let Some(path) = r.path() {
                    let res = if r.is_update() {
                        let res = self.paths.type_path(
                            path,
                            &self.generics,
                            self.in_interface,
                            self.diags,
                        )?;
                        self.structure(res, path.significant_span())?
                    } else {
                        self.ctor_path(path)?
                    };
                    self.record_path(path, res);
                }
                for entry in r.entries() {
                    match entry {
                        RecordEntry::Field(field) => match field.value() {
                            Some(value) => self.expr(value)?,
                            None => {
                                // A punned path binds its last name (D-1640).
                                if let Some(name) = field.last_name() {
                                    let res = self.name_ref(name)?;
                                    self.res.names.insert(field.syntax().id(), res);
                                }
                            }
                        },
                        RecordEntry::Spread(spread) => {
                            if let Some(value) = spread.value() {
                                self.expr(value)?;
                            }
                        }
                    }
                }
            }
            Expr::Tuple(t) => {
                for elem in t.elements() {
                    self.expr(elem)?;
                }
            }
            Expr::Paren(p) => {
                if let Some(inner) = p.inner() {
                    self.expr(inner)?;
                }
            }
            Expr::List(l) => {
                for item in l.items() {
                    match item {
                        ListItem::Expr(e) => self.expr(e)?,
                        ListItem::Spread(s) => {
                            if let Some(value) = s.value() {
                                self.expr(value)?;
                            }
                        }
                    }
                }
            }
            Expr::Block(b) => self.block(b)?,
            Expr::Closure(c) => {
                self.push_scope();
                self.params(c.params(), "closure")?;
                self.ret(c.ret_type())?;
                if let Some(body) = c.body() {
                    self.block_contents(body)?;
                }
                self.pop_scope(c.body().map_or_else(|| after_open(c.syntax()), block_end));
            }
            Expr::Case(c) => {
                for subject in c.subjects() {
                    self.expr(subject)?;
                }
                for arm in c.arms() {
                    self.push_scope();
                    let has_body = match arm {
                        CaseArmKind::Case(arm) => arm.body().is_some(),
                        CaseArmKind::Cond(arm) => arm.body().is_some(),
                    };
                    match arm {
                        CaseArmKind::Case(arm) => {
                            let mut state = PatState::default();
                            for pat in arm.patterns() {
                                self.pat(pat, LocalKind::CaseArm, &mut state)?;
                            }
                            if let Some(cond) =
                                arm.guard().and_then(cheby_syntax::ast::Guard::condition)
                            {
                                self.expr(cond)?;
                            }
                            if let Some(body) = arm.body() {
                                self.expr(body)?;
                            }
                        }
                        CaseArmKind::Cond(arm) => {
                            if let Some(cond) = arm.condition() {
                                self.expr(cond)?;
                            }
                            if let Some(body) = arm.body() {
                                self.expr(body)?;
                            }
                        }
                    }
                    self.pop_scope(settled_end(arm.syntax(), has_body));
                }
            }
            Expr::Panic(p) => {
                if let Some(message) = p.message().and_then(Message::value) {
                    self.expr(message)?;
                }
            }
            Expr::Todo(t) => {
                if let Some(message) = t.message().and_then(Message::value) {
                    self.expr(message)?;
                }
            }
            Expr::Binary(b) => {
                if let Some(lhs) = b.lhs() {
                    self.expr(lhs)?;
                }
                if let Some(rhs) = b.rhs() {
                    self.expr(rhs)?;
                }
            }
            Expr::Prefix(p) => {
                if let Some(operand) = p.operand() {
                    self.expr(operand)?;
                }
            }
            Expr::Call(c) => {
                if let Some(callee) = c.callee() {
                    self.expr(callee)?;
                }
                for arg in c.args() {
                    if let Arg::Expr(e) = arg {
                        self.expr(e)?;
                    }
                }
            }
            Expr::Field(f) => {
                if let Some(receiver) = f.receiver() {
                    self.expr(receiver)?;
                }
            }
        }
        Ok(())
    }

    /// A bare name used as a value: an interpolation root or a punned
    /// record field.
    fn name_ref(&mut self, name: Ident<'_>) -> Result<Res, Ice> {
        let interned = self.intern(name.text());
        self.unqualified_value(interned, name.span())
    }

    fn unqualified_value(&mut self, name: Name, span: Span) -> Result<Res, Ice> {
        if let Some(local) = self.lookup_local(name) {
            return Ok(Res::Local(local));
        }
        let Some(entry) = self.paths.scope.get(Namespace::Value, name).copied() else {
            let mut diag = self.paths.unknown(name, span, Namespace::Value, "value");
            if let Some(help) = self.clause.and_then(|clause| clause.help(self.text(name))) {
                diag.helps.clear();
                diag = diag.with_help(help);
            }
            if diag.helps.is_empty() {
                let text = self.text(name);
                let mut locals: Vec<&str> = self
                    .scopes
                    .iter()
                    .flatten()
                    .map(|&(n, _)| self.text(n))
                    .collect();
                locals.sort_unstable();
                if let Some(close) = crate::closest_name(text, locals) {
                    diag = diag.with_suggestion(
                        format!("a binding with a similar name exists: `{close}`"),
                        span,
                        close,
                    );
                }
            }
            if let Some(&(_, declared)) = self.later_fns.iter().rev().find(|(n, _)| *n == name) {
                diag = diag.with_secondary(declared, "declared later").with_note(
                    "a local function is in scope only after its declaration and inside its \
                         own body, so it can call itself and the local functions before it (D-110)",
                );
            }
            self.diags.push(diag);
            return Ok(Res::Err);
        };
        match entry.res {
            Res::Module(_) => {
                let text = self.text(name);
                self.diags.push(
                    Diagnostic::new(
                        codes::UNRESOLVED_NAME,
                        format!("`{text}` is a module, not a value"),
                    )
                    .with_primary(span, "")
                    .with_help(format!("use one of its items, such as `{text}::name`")),
                );
                Ok(Res::Err)
            }
            res @ (Res::Local(_) | Res::Def(_) | Res::TyParam(_) | Res::SelfTy | Res::Err) => {
                self.structure(res, span)
            }
        }
    }

    /// `res`, or [`Res::Err`] if it is a constructor or type whose
    /// structure is not visible here (E0043, §4.3.4, D-048, D-151).
    fn structure(&mut self, res: Res, span: Span) -> Result<Res, Ice> {
        if let Res::Def(def) = res
            && !self.paths.check_structure(def, span, self.diags)?
        {
            return Ok(Res::Err);
        }
        Ok(res)
    }

    fn def_kind(&self, def: DefId) -> Option<DefKind> {
        if def.module == self.paths.input.module {
            return self.paths.items.get(def.index).map(|item| item.kind);
        }
        self.paths.input.deps.item(def).map(|item| item.kind)
    }

    fn value_path(&mut self, path: PathNode<'_>) -> Result<Res, Ice> {
        match self.paths.shape(path) {
            PathShape::Name(name, span) => self.unqualified_value(name, span),
            PathShape::Qualified { module, name } => {
                let Some(target) = self.paths.module_qualifier(module, self.diags) else {
                    return Ok(Res::Err);
                };
                let res =
                    self.paths
                        .in_module(target, Namespace::Value, name, module.1, self.diags)?;
                self.structure(res, name.1)
            }
            PathShape::InterfaceFn {
                module,
                iface,
                name,
            } => self.paths.interface_fn(module, iface, name, self.diags),
            PathShape::Invalid => {
                self.diags.push(invalid_path(path.significant_span()));
                Ok(Res::Err)
            }
        }
    }

    /// The path of a constructor pattern or record expression.
    fn ctor_path(&mut self, path: PathNode<'_>) -> Result<Res, Ice> {
        let res = match self.paths.shape(path) {
            PathShape::Name(name, span) => {
                let Some(entry) = self.paths.scope.get(Namespace::Value, name) else {
                    let diag = self
                        .paths
                        .unknown(name, span, Namespace::Value, "constructor");
                    self.diags.push(diag);
                    return Ok(Res::Err);
                };
                entry.res
            }
            PathShape::Qualified { module, name } => {
                let Some(target) = self.paths.module_qualifier(module, self.diags) else {
                    return Ok(Res::Err);
                };
                self.paths
                    .in_module(target, Namespace::Value, name, module.1, self.diags)?
            }
            PathShape::InterfaceFn { .. } | PathShape::Invalid => {
                self.diags.push(invalid_path(path.significant_span()));
                return Ok(Res::Err);
            }
        };
        if let Res::Def(def) = res
            && self.def_kind(def) != Some(DefKind::Ctor)
        {
            let text = path.name().map_or("", |n| n.text());
            self.diags.push(
                Diagnostic::new(
                    codes::UNRESOLVED_NAME,
                    format!("`{text}` is not a constructor"),
                )
                .with_primary(path.significant_span(), ""),
            );
            return Ok(Res::Err);
        }
        let span = path
            .name()
            .map_or_else(|| path.significant_span(), AstToken::span);
        self.structure(res, span)
    }

    /// Binds the names of a pattern. A name bound in several alternatives
    /// is one local; a name bound twice on one path through the pattern is
    /// E0044 (§6.2); alternatives that bind different names are E0062
    /// (§6.7).
    fn pat(&mut self, pat: Pat<'_>, kind: LocalKind, state: &mut PatState) -> Result<(), Ice> {
        match pat {
            Pat::Wildcard(_) | Pat::Literal(_) => {}
            Pat::Ident(p) => {
                if let Some(name) = p.name() {
                    self.bind_pat(name, kind, p.syntax().id(), state)?;
                }
            }
            Pat::Ctor(p) => {
                if let Some(path) = p.path() {
                    let res = self.ctor_path(path)?;
                    self.record_path(path, res);
                }
                match p.fields() {
                    Some(CtorPatFields::Positional(list)) => {
                        for sub in list.patterns() {
                            self.pat(sub, kind, state)?;
                        }
                    }
                    Some(CtorPatFields::Named(list)) => {
                        for entry in list.entries() {
                            if let FieldPatEntry::Field(field) = entry {
                                match field.pattern() {
                                    Some(sub) => self.pat(sub, kind, state)?,
                                    None => {
                                        if let Some(name) = field.name() {
                                            self.bind_pat(name, kind, field.syntax().id(), state)?;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    None => {}
                }
            }
            Pat::Tuple(p) => {
                for sub in p.elements() {
                    self.pat(sub, kind, state)?;
                }
            }
            Pat::List(p) => {
                for item in p.items() {
                    match item {
                        ListPatItem::Pat(sub) => self.pat(sub, kind, state)?,
                        ListPatItem::Rest(rest) => {
                            if let Some(name) = rest.name() {
                                self.bind_pat(name, kind, rest.syntax().id(), state)?;
                            }
                        }
                    }
                }
            }
            Pat::Paren(p) => {
                if let Some(inner) = p.inner() {
                    self.pat(inner, kind, state)?;
                }
            }
            Pat::Or(p) => self.alternatives(p, kind, state)?,
            Pat::As(p) => {
                if let Some(inner) = p.pattern() {
                    self.pat(inner, kind, state)?;
                }
                if let Some(name) = p.name() {
                    self.bind_pat(name, kind, p.syntax().id(), state)?;
                }
            }
        }
        Ok(())
    }

    /// `p1 | p2 | …`: each alternative starts from the names bound before
    /// it, and every alternative must bind the same names (§6.7). One
    /// E0062 per alternative that lacks names, naming all of them
    /// (D-506).
    fn alternatives(
        &mut self,
        p: cheby_syntax::ast::OrPat<'_>,
        kind: LocalKind,
        state: &mut PatState,
    ) -> Result<(), Ice> {
        let before = state.current.len();
        let mut per_alt: Vec<(Span, Vec<(Name, Span)>)> = Vec::new();
        for alt in p.alternatives() {
            state.current.truncate(before);
            self.pat(alt, kind, state)?;
            let bound = state.current.get(before..).unwrap_or_default().to_vec();
            per_alt.push((alt.significant_span(), bound));
        }
        // Every name some alternative binds, at its first binding.
        let mut union: Vec<(Name, Span)> = Vec::new();
        for (_, bound) in &per_alt {
            for &(name, span) in bound {
                if !union.iter().any(|(n, _)| *n == name) {
                    union.push((name, span));
                }
            }
        }
        for (alt_span, bound) in &per_alt {
            let missing: Vec<(Name, Span)> = union
                .iter()
                .copied()
                .filter(|(name, _)| !bound.iter().any(|(n, _)| n == name))
                .collect();
            if !missing.is_empty() {
                self.diags.push(self.missing_bindings(*alt_span, &missing));
            }
        }
        state.current.truncate(before);
        state.current.extend(union);
        Ok(())
    }

    /// E0062 for an alternative that does not bind `missing`.
    fn missing_bindings(&self, alt: Span, missing: &[(Name, Span)]) -> Diagnostic {
        let names: Vec<String> = missing
            .iter()
            .map(|&(name, _)| format!("`{}`", self.text(name)))
            .collect();
        let list = match names.as_slice() {
            [] => String::new(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        };
        let mut diag = Diagnostic::new(
            codes::ALTERNATIVE_BINDINGS,
            format!("this alternative does not bind {list}"),
        )
        .with_primary(alt, format!("binds no {list}"));
        for &(name, span) in missing {
            diag = diag.with_secondary(span, format!("`{}` is bound here", self.text(name)));
        }
        diag.with_note("every alternative of a pattern must bind the same names (§6.7)")
            .with_help(
                "bind the same names in every alternative, or match the value with `_` where it \
                 is not needed",
            )
    }

    fn bind_pat(
        &mut self,
        name: Ident<'_>,
        kind: LocalKind,
        node: NodeId,
        state: &mut PatState,
    ) -> Result<(), Ice> {
        let interned = self.intern(name.text());
        let span = name.span();
        if let Some(&(_, first)) = state.current.iter().find(|(n, _)| *n == interned) {
            let text = name.text();
            self.diags.push(
                Diagnostic::new(
                    codes::SHADOWED_NAME,
                    format!("`{text}` is bound twice in this pattern"),
                )
                .with_primary(span, "bound again here")
                .with_secondary(first, "first bound here")
                .with_help(format!(
                    "give one of them a new name, such as `{}_2`, or match it with `_`",
                    to_snake_case(text)
                )),
            );
            if let Some(&local) = state.shared.get(&interned) {
                self.res.bindings.insert(node, local);
            }
            return Ok(());
        }
        if let Some(&local) = state.shared.get(&interned) {
            // Bound by an earlier alternative: the same local.
            self.res.bindings.insert(node, local);
        } else {
            let local = self.bind(name, kind, node)?;
            state.shared.insert(interned, local);
        }
        state.current.push((interned, span));
        Ok(())
    }
}

fn invalid_path(span: Span) -> Diagnostic {
    Diagnostic::new(
        codes::UNRESOLVED_NAME,
        "a qualified path names one imported module and one item",
    )
    .with_primary(span, "")
    .with_help("write `module::item` after `import …::module` (§7.5.2)")
}
