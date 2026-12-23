//! Contracts (§4.2.2, §4.3.5): the clauses of a function, a local
//! function and a type's invariant, checked in every build (D-2340).
//!
//! A `requires` clause's condition is a `Bool` over the parameters, an
//! `ensures` clause's pattern binds the result, as an invariant's binds a
//! value of its type, and its condition is a `Bool` too. A message after
//! `as` is a `String`, and a `decreases` clause's measure an `Int` or a
//! tuple of them (D-2543). The clauses become an
//! [`ExprKind::Contracted`] around the body, which MIR lowering checks
//! where the function is called and where it returns (D-2622).
//!
//! The errors of the contracts' session are here: a name in the contract
//! of a top-level function or of a type's invariant that some place which
//! sees the function or the type cannot see (E0083, D-2337), an `ensures`
//! clause on a function that returns `Never` (E0084) and a clause on
//! `main` (E0085, D-2340).

use cheby_diag::{Diagnostic, Span, codes};
use cheby_iface::{
    CtorFields, DefId, DefIndex, DefKind, Ice, InterfaceCheck, ItemSig, ModuleId, ModuleInterface,
    Ty, Vis, checked_fn, sym,
};
use cheby_resolve::{ItemDef, Res};
use cheby_syntax::SyntaxKind;
use cheby_syntax::ast::{
    AliasDecl, AstNode, ContractClause, FnDecl, InterfaceFn, InvariantClause, Message, Param,
    Refinement, TypeDecl,
};

use super::pat::PatSite;
use super::{BodyCx, CheckedItem, Expected};
use crate::TypesInput;
use crate::infer::InferTy;
use crate::thir::{self, Body, ExprId, ExprKind, Lit};

/// What the names of a contract must be visible to (D-2337): the places
/// that see its top-level function, or its type.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Audience {
    /// The visibility every named item must have at least.
    pub vis: Vis,
    /// The type whose invariant this is: its own constructors and fields
    /// are always allowed, since the invariant is private to its package
    /// unless the type is `exposed`.
    pub own_type: Option<DefId>,
    /// The span of the function's or the type's name, for the label.
    pub owner: Span,
    /// "function" or "type", for the label.
    pub what: &'static str,
}

impl BodyCx<'_> {
    /// Checks the clauses `clauses` of a function whose result has type
    /// `ret`. `None` when it has none.
    pub(crate) fn contract<'t>(
        &mut self,
        clauses: impl Iterator<Item = ContractClause<'t>>,
        ret: &InferTy,
    ) -> Result<Option<thir::Contract>, Ice> {
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        let mut decreases = None;
        let mut any = false;
        let bool_ty = Expected::plain(InferTy::Known(Ty::BOOL));
        for clause in clauses {
            any = true;
            match clause {
                ContractClause::Requires(c) => {
                    let Some(cond) = c.condition() else {
                        self.errored = true;
                        continue;
                    };
                    let cond = self.check_expr(cond, Some(&bool_ty))?;
                    let message = self.clause_message(c.message())?;
                    requires.push(thir::Clause { cond, message });
                }
                ContractClause::Ensures(c) => {
                    if let Some(clause) = self.binding_clause(
                        c.pattern(),
                        c.condition(),
                        c.message(),
                        ret,
                        PatSite::Ensures,
                    )? {
                        ensures.push(clause);
                    }
                }
                ContractClause::Decreases(c) => {
                    let Some(measure) = c.measure() else {
                        self.errored = true;
                        continue;
                    };
                    decreases = Some(self.measure(measure)?);
                }
                // Reported by the parser (D-2583).
                ContractClause::Invariant(_) => self.errored = true,
            }
        }
        if !any {
            return Ok(None);
        }
        Ok(Some(thir::Contract {
            requires: requires.into(),
            ensures: ensures.into(),
            decreases,
            ..thir::Contract::default()
        }))
    }

    /// A type's invariant as the one `ensures` clause of its check, whose
    /// value has type `ty` (D-2335, D-2622).
    pub(crate) fn invariant(
        &mut self,
        clause: InvariantClause<'_>,
        ty: Ty,
    ) -> Result<Option<thir::Contract>, Ice> {
        let checked = self.binding_clause(
            clause.pattern(),
            clause.condition(),
            clause.message(),
            &InferTy::Known(ty),
            PatSite::Invariant,
        )?;
        Ok(checked.map(|ensures| thir::Contract {
            ensures: Box::new([ensures]),
            ..thir::Contract::default()
        }))
    }

    /// An `ensures` clause or an invariant: the pattern against `ty`,
    /// then the condition and the message.
    fn binding_clause(
        &mut self,
        pat: Option<cheby_syntax::ast::Pat<'_>>,
        cond: Option<cheby_syntax::ast::Expr<'_>>,
        message: Option<Message<'_>>,
        ty: &InferTy,
        site: PatSite,
    ) -> Result<Option<thir::Ensures>, Ice> {
        let (Some(pat), Some(cond)) = (pat, cond) else {
            // A syntax error.
            self.errored = true;
            return Ok(None);
        };
        let pat = self.check_pat(pat, ty, site)?;
        let bool_ty = Expected::plain(InferTy::Known(Ty::BOOL));
        let cond = self.check_expr(cond, Some(&bool_ty))?;
        let message = self.clause_message(message)?;
        Ok(Some(thir::Ensures { pat, cond, message }))
    }

    /// The `as` message of a clause, a `String`.
    fn clause_message(&mut self, message: Option<Message<'_>>) -> Result<Option<ExprId>, Ice> {
        match message.and_then(Message::value) {
            Some(m) => Ok(Some(
                self.check_expr(m, Some(&super::expr::string_message()))?,
            )),
            None => Ok(None),
        }
    }

    /// The measure of a `decreases` clause: an `Int` or a tuple of
    /// `Int`s (D-2543), else E0047 (D-2628).
    fn measure(&mut self, measure: cheby_syntax::ast::Expr<'_>) -> Result<ExprId, Ice> {
        let id = self.check_expr(measure, None)?;
        let ty = self.ty_of(id)?;
        let resolved = self.infcx.resolve(&ty)?;
        let int = InferTy::Known(Ty::INT);
        let ok = match &resolved {
            InferTy::Tuple(elems) => {
                let mut ok = !elems.is_empty();
                for elem in &**elems {
                    ok &= self.infcx.unify(elem, &int)?.is_ok();
                }
                ok
            }
            InferTy::Known(Ty::ERROR) => true,
            InferTy::Known(_) | InferTy::Var(_) | InferTy::Named { .. } | InferTy::Fn { .. } => {
                self.infcx.unify(&resolved, &int)?.is_ok()
            }
        };
        if !ok {
            let shown = self.show(&ty);
            let span = self.span_of(id)?;
            self.report(
                Diagnostic::new(
                    codes::TYPE_MISMATCH,
                    format!(
                        "a `decreases` measure must be an `Int` or a tuple of `Int`s, found \
                         `{shown}`"
                    ),
                )
                .with_primary(span, format!("this has type `{shown}`"))
                .with_help(
                    "measure the recursion with an `Int` that each call makes smaller, or a \
                     tuple of them compared in order (D-2543)",
                ),
            );
        }
        Ok(id)
    }

    /// `body` with `contract` around it, of `body`'s type.
    pub(crate) fn contracted(
        &mut self,
        body: ExprId,
        contract: thir::Contract,
    ) -> Result<ExprId, Ice> {
        let ty = self.ty_of(body)?;
        let span = self.span_of(body)?;
        self.push(
            ExprKind::Contracted {
                body,
                contract: Box::new(contract),
            },
            ty,
            span,
        )
    }

    /// E0083 for every item, constructor or field that the clauses
    /// `clauses` name and that `audience` cannot see (D-2337, D-2624). The
    /// clauses' paths are read from the resolution, and their field reads
    /// from the checked expressions `exprs`.
    pub(crate) fn check_contract_names<'t>(
        &mut self,
        clauses: impl Iterator<Item = cheby_syntax::SyntaxNode<'t>>,
        exprs: &[ExprId],
        audience: Audience,
    ) -> Result<(), Ice> {
        if audience.vis == Vis::Priv {
            return Ok(());
        }
        let mut found: Vec<(Span, DefId)> = Vec::new();
        for clause in clauses {
            for node in clause.descendants() {
                if node.kind() != SyntaxKind::PATH {
                    continue;
                }
                if let Some(Res::Def(def)) = self.res.paths.get(&node.id()).copied() {
                    found.push((node.span(), def));
                }
            }
        }
        let mut stack: Vec<ExprId> = exprs.to_vec();
        while let Some(id) = stack.pop() {
            let expr = self.exprs.try_get(id, "expression")?;
            if let ExprKind::Field { index_per_ctor, .. } = &expr.kind
                && let Some(&(ctor, _)) = index_per_ctor.first()
            {
                found.push((expr.span, ctor));
            }
            if let ExprKind::RecordUpdate { fields, .. } = &expr.kind {
                for field in fields {
                    for step in field.steps() {
                        if let Some(&(ctor, _)) = step.first() {
                            found.push((expr.span, ctor));
                        }
                    }
                }
            }
            stack.extend(expr.kind.children());
        }
        found.sort_by_key(|(span, _)| (span.range.start(), span.range.end()));
        found.dedup_by_key(|(span, _)| *span);
        for (span, def) in found {
            if let Some(diag) = self.less_visible(span, def, audience)? {
                self.report(diag);
            }
        }
        Ok(())
    }

    /// E0083 at `span`, where a contract that `audience` sees names `def`,
    /// if `def` is less visible.
    fn less_visible(
        &self,
        span: Span,
        def: DefId,
        audience: Audience,
    ) -> Result<Option<Diagnostic>, Ice> {
        if def.module == ModuleId::BUILTIN
            || self.input.modules.try_get(def.module)?.package != self.input.package
        {
            // Anything of another package that a contract can name is
            // `pub`, and its structure `exposed`.
            return Ok(None);
        }
        let item = self.input.item(self.own, def)?;
        let names = &self.input.globals.names;
        let (vis, what) = match item.kind {
            DefKind::Ctor => {
                let ty_index = item
                    .parent
                    .ok_or_else(|| Ice::new("a constructor without a type"))?;
                let ty_def = DefId::new(def.module, ty_index);
                if audience.own_type == Some(ty_def) {
                    return Ok(None);
                }
                let ty = self.input.item(self.own, ty_def)?;
                let exposed = matches!(&ty.sig, ItemSig::Type(t) if t.exposed);
                let vis = if ty.vis == Vis::Pub && !exposed {
                    Vis::Package
                } else {
                    ty.vis
                };
                let what = format!(
                    "the constructors and fields of `{}`, which {}",
                    names.get(ty.name),
                    describe(vis, true)
                );
                (vis, what)
            }
            DefKind::InterfaceFn => {
                let parent = item
                    .parent
                    .ok_or_else(|| Ice::new("an interface function without its interface"))?;
                let iface = self.input.item(self.own, DefId::new(def.module, parent))?;
                let what = format!(
                    "`{}`, a function of `{}`, which {}",
                    names.get(item.name),
                    names.get(iface.name),
                    describe(iface.vis, false)
                );
                (iface.vis, what)
            }
            DefKind::Fn | DefKind::Type | DefKind::Alias | DefKind::Const | DefKind::Interface => {
                let what = format!(
                    "`{}`, which {}",
                    names.get(item.name),
                    describe(item.vis, false)
                );
                (item.vis, what)
            }
            DefKind::Test | DefKind::Check => return Ok(None),
        };
        if vis >= audience.vis {
            return Ok(None);
        }
        let seen_by = match audience.vis {
            Vis::Pub => "every package",
            Vis::Package | Vis::Priv => "every module of its package",
        };
        let (clause, decision) = match audience.what {
            "type" => ("invariant", "D-2337"),
            "alias" => ("condition", "D-2529"),
            _ => ("contract", "D-2337"),
        };
        let owner = audience.what;
        Ok(Some(
            Diagnostic::new(
                codes::CONTRACT_NAMES_HIDDEN_ITEM,
                format!("this {clause} names {what}"),
            )
            .with_primary(span, "named here")
            .with_secondary(
                audience.owner,
                format!("the {clause} of this {owner} is seen by {seen_by}"),
            )
            .with_help(format!(
                "every place that sees the {owner} sees its {clause}, so the {clause} names only \
                 what those places can see ({decision}); make the item as visible as the \
                 {owner}, or state the condition with items that are"
            )),
        ))
    }
}

impl BodyCx<'_> {
    /// The checks of the refined aliases of the written type `ty` (D-2523,
    /// D-2718), whose paths are the signature's when `sig`, else the
    /// body's. `root` ends the path to a value that fails inside it.
    /// `None` when it names no refined alias.
    pub(crate) fn refined(
        &self,
        ty: cheby_syntax::ast::Type<'_>,
        sig: bool,
        root: &str,
    ) -> Result<Option<thir::Refined>, Ice> {
        let paths = if sig {
            &self.input.resolved.sig_paths
        } else {
            &self.res.paths
        };
        let Some(shape) = crate::refine::shape_of(self.input, ty, paths)? else {
            return Ok(None);
        };
        let (checks, ctors) = crate::refine::reaches(self.input, self.own, &shape)?;
        Ok(Some(thir::Refined {
            shape,
            span: ty.significant_span(),
            root: root.into(),
            checks: checks.into(),
            ctors: ctors.into(),
        }))
    }
}

impl BodyCx<'_> {
    /// `arg`, the value of field `field` of a construction of `ctor` at
    /// `span`, wrapped where the field's written type holds a function
    /// type with a refined alias among its parameter types (D-2525,
    /// D-2820), as [`ExprKind::Refined`] with nothing to check; else
    /// `arg` itself.
    pub(crate) fn wrapped_field(
        &mut self,
        ctor: DefId,
        field: u32,
        arg: ExprId,
        span: Span,
    ) -> Result<ExprId, Ice> {
        let item = self.input.item(self.own, ctor)?;
        let ItemSig::Ctor(sig) = &item.sig else {
            return Ok(arg);
        };
        let Some((_, shape)) = sig.wraps.iter().find(|(i, _)| *i == field) else {
            return Ok(arg);
        };
        let names = &self.input.globals.names;
        let root = match &sig.fields {
            CtorFields::Named(fields) => usize::try_from(field)
                .ok()
                .and_then(|i| fields.get(i))
                .map_or_else(String::new, |&(name, _)| names.get(name).to_owned()),
            CtorFields::Unit | CtorFields::Positional(_) => {
                format!("field {field} of {}", names.get(item.name))
            }
        };
        let shape = shape.clone();
        let (checks, ctors) = crate::refine::reaches(self.input, self.own, &shape)?;
        let ty = self.ty_of(arg)?;
        self.push(
            ExprKind::Refined {
                value: arg,
                check: Box::new(thir::Refined {
                    shape,
                    span,
                    root: root.into(),
                    checks: checks.into(),
                    ctors: ctors.into(),
                }),
            },
            ty,
            span,
        )
    }

    /// `fields`, the fields of a record construction of `ctor` at `span`
    /// by index, each wrapped as [`Self::wrapped_field`] says.
    pub(crate) fn wrapped_record(
        &mut self,
        ctor: DefId,
        fields: Vec<(u32, ExprId)>,
        span: Span,
    ) -> Result<Box<[(u32, ExprId)]>, Ice> {
        let mut out = Vec::with_capacity(fields.len());
        for (index, value) in fields {
            out.push((index, self.wrapped_field(ctor, index, value, span)?));
        }
        Ok(out.into())
    }

    /// `args`, the fields of a construction of `ctor` at `span` in field
    /// order, each wrapped as [`Self::wrapped_field`] says.
    pub(crate) fn wrapped_fields(
        &mut self,
        ctor: DefId,
        args: Box<[ExprId]>,
        span: Span,
    ) -> Result<Box<[ExprId]>, Ice> {
        let wraps = matches!(
            &self.input.item(self.own, ctor)?.sig,
            ItemSig::Ctor(sig) if !sig.wraps.is_empty()
        );
        if !wraps {
            return Ok(args);
        }
        let mut out = Vec::with_capacity(args.len());
        for (i, arg) in (0_u32..).zip(args) {
            out.push(self.wrapped_field(ctor, i, arg, span)?);
        }
        Ok(out.into())
    }
}

/// The name a pattern binds, as the root of a path into the value it
/// matches (D-2721), or `default` for a pattern that is not a name.
pub(crate) fn root_of(pat: cheby_syntax::ast::Pat<'_>, default: &str) -> String {
    use cheby_syntax::ast::AstToken;
    if let cheby_syntax::ast::Pat::Ident(pat) = pat
        && let Some(name) = pat.name()
    {
        return name.text().to_owned();
    }
    default.to_owned()
}

/// `contract` with the refined aliases `params` and `ret` of a function's
/// signature (D-2523, D-2555); a contract of them alone when the function
/// has no clauses, and `None` when it has neither.
pub(crate) fn with_refined(
    contract: Option<thir::Contract>,
    params: Vec<Option<thir::Refined>>,
    ret: Option<thir::Refined>,
) -> Option<thir::Contract> {
    let any_param = params.iter().any(Option::is_some);
    if contract.is_none() && !any_param && ret.is_none() {
        return None;
    }
    let mut contract = contract.unwrap_or_default();
    if any_param {
        contract.params = params.into();
    }
    contract.ret = ret;
    Some(contract)
}

/// How visible an item of visibility `vis` is, for E0083's message.
/// `plural` for constructors and fields.
const fn describe(vis: Vis, plural: bool) -> &'static str {
    match (vis, plural) {
        (Vis::Priv, false) => "is `priv`",
        (Vis::Priv, true) => "are private to its module",
        (Vis::Package, false) => "is not `pub`",
        (Vis::Package, true) => "are not visible outside its package",
        (Vis::Pub, false) => "is `pub`",
        (Vis::Pub, true) => "are `pub`",
    }
}

/// The expressions of `contract`'s clauses, in written order.
pub(crate) fn clause_exprs(contract: &thir::Contract) -> Vec<ExprId> {
    let mut out = Vec::new();
    for clause in &contract.requires {
        out.push(clause.cond);
        out.extend(clause.message);
    }
    for clause in &contract.ensures {
        out.push(clause.cond);
        out.extend(clause.message);
    }
    out.extend(contract.decreases);
    out
}

/// E0084 for an `ensures` clause of a function that returns `Never`, and
/// E0085 for a clause of `main` (D-2340), or a refined alias in its
/// signature, which adds one (D-2523, D-2678).
pub(crate) fn misplaced_clauses(
    input: &TypesInput<'_>,
    decl: FnDecl<'_>,
    item: &ItemDef,
    ret: Ty,
) -> Result<Vec<Diagnostic>, Ice> {
    let mut out = Vec::new();
    if item.name == sym::MAIN {
        let written = decl
            .params()
            .filter_map(Param::ty)
            .chain(decl.ret_type().and_then(cheby_syntax::ast::RetType::ty));
        for ty in written {
            let mut refined = Vec::new();
            crate::sig::refined_in(input, ty, &mut refined, &mut Vec::new())?;
            let Some(&first) = refined.first() else {
                continue;
            };
            let alias_name = if first.module == input.module {
                input.resolved.item(first.index).map(|alias| alias.name)
            } else {
                input.deps.item(first).map(|alias| alias.name)
            };
            let name = alias_name.map_or("?", |n| input.globals.names.get(n));
            out.push(
                Diagnostic::new(
                    codes::CONTRACT_ON_MAIN,
                    "`main`'s signature cannot name a refined alias",
                )
                .with_primary(
                    ty.syntax().span(),
                    format!("the refined alias `{name}` adds a contract clause to `main`"),
                )
                .with_note(
                    "a refined alias in a signature adds a `requires` or an `ensures` clause \
                     (D-2523), and nothing calls `main` to check it (D-2340)",
                )
                .with_help(
                    "write the type the alias stands for, and check the value in the body with \
                     `assert` or a `let` annotated with the alias",
                ),
            );
        }
    }
    for clause in decl.contract() {
        let span = keyword_span(clause.syntax());
        if item.name == sym::MAIN {
            out.push(
                Diagnostic::new(codes::CONTRACT_ON_MAIN, "`main` cannot have a contract")
                    .with_primary(span, "a clause of `main`")
                    .with_note(
                        "nothing calls `main`, so no call would check its clauses, and its \
                         result goes to the runtime (D-2340)",
                    )
                    .with_help("check the program's input with `assert` or `case` in the body"),
            );
            continue;
        }
        if ret == Ty::NEVER && matches!(clause, ContractClause::Ensures(_)) {
            out.push(
                Diagnostic::new(
                    codes::ENSURES_ON_NEVER,
                    "a function that returns `Never` cannot have an `ensures` clause",
                )
                .with_primary(span, "this clause would never be checked")
                .with_note(
                    "a function of type `Never` never returns, so there is no result to check \
                     (D-2340)",
                )
                .with_help("remove the clause"),
            );
        }
    }
    Ok(out)
}

/// The span of a clause's keyword.
fn keyword_span(node: cheby_syntax::SyntaxNode<'_>) -> Span {
    node.first_token()
        .map_or_else(|| node.span(), cheby_syntax::SyntaxToken::span)
}

/// Whether item collection gave the function `index` the check of its
/// `requires` clauses or of the refined aliases of its parameters (D-2622,
/// D-2719).
pub(crate) fn has_requires_item(input: &TypesInput<'_>, index: DefIndex) -> Result<bool, Ice> {
    let item = input
        .resolved
        .item(index)
        .ok_or_else(|| Ice::new("a function missing from its module"))?;
    Ok(input
        .resolved
        .items
        .iter()
        .any(|other| other.kind == DefKind::Check && other.node == item.node))
}

/// The functions made for the `requires` clauses of the function `index`,
/// whose checked `body` holds them: none without clauses.
///
/// - Their check (D-2622): the same body, whose clauses MIR lowering turns
///   into a function that returns the message of the clause that fails, or
///   `""`.
/// - The function that the packages of interfaces hold (D-2952): the same
///   body again, whose clauses lowering turns into checks that panic, before
///   a tail call of the function.
pub(crate) fn requires_checks(
    input: &TypesInput<'_>,
    index: DefIndex,
    item: &ItemDef,
    body: Option<&Body>,
) -> Result<Vec<thir::FnDef>, Ice> {
    let Some(body) = body else {
        return Ok(Vec::new());
    };
    if !has_requires_item(input, index)? {
        return Ok(Vec::new());
    }
    // The check holds the `requires` clauses alone: the function checks
    // its `ensures` clauses itself.
    let mut body = body.clone();
    if let Some(thir::Expr {
        kind: ExprKind::Contracted { contract, .. },
        ..
    }) = body.exprs.get_mut(body.value)
    {
        contract.ensures = Box::default();
        contract.ret = None;
    }
    let of = input.def_id(index);
    Ok(input
        .resolved
        .items
        .iter_enumerated()
        .filter(|(_, other)| other.kind == DefKind::Check && other.node == item.node)
        .map(|(made, other)| thir::FnDef {
            def: input.def_id(made),
            span: item.name_span,
            native_external: None,
            js_external: None,
            body: Some(body.clone()),
            entry: None,
            requires_checks: Vec::new(),
            foreign_checks: None,
            check_of: Some(
                if checked_fn(input.globals.names.get(other.name)).is_some() {
                    thir::CheckOf::Checked(of)
                } else {
                    thir::CheckOf::Requires(of)
                },
            ),
        })
        .collect())
}

/// The `ensures` clauses and the refined return type of a function with
/// an `@external` (D-2769), and its parameters with function values to wrap
/// (D-2899), out of `body`, the function's checked body or the body of its
/// clauses: a copy whose contract holds only them, around a placeholder in
/// place of the function's own body, which lowering replaces with the
/// foreign call. `None` when it has none of them.
pub(crate) fn foreign_checks(body: &Body) -> Result<Option<Box<Body>>, Ice> {
    let Some(thir::Expr {
        kind: ExprKind::Contracted { contract, .. },
        span,
        ..
    }) = body.exprs.get(body.value)
    else {
        return Ok(None);
    };
    // The callers check the refined aliases of the parameters (D-2331), but a
    // function value is wrapped where the function is entered (D-2820).
    let wrapped: Vec<Option<thir::Refined>> = contract
        .params
        .iter()
        .map(|refined| {
            let refined = refined.as_ref()?;
            Some(thir::Refined {
                shape: refined.shape.wrap_part()?,
                ..refined.clone()
            })
        })
        .collect();
    let wraps = wrapped.iter().any(Option::is_some);
    if contract.ensures.is_empty() && contract.ret.is_none() && !wraps {
        return Ok(None);
    }
    let span = *span;
    let mut checks = body.clone();
    let placeholder = checks.exprs.push(thir::Expr {
        kind: ExprKind::Lit(Lit::Str("".into())),
        ty: Ty::STRING,
        span,
    })?;
    if let Some(thir::Expr {
        kind: ExprKind::Contracted { body, contract },
        ..
    }) = checks.exprs.get_mut(checks.value)
    {
        *body = placeholder;
        // The callers check the `requires` clauses (D-2331).
        contract.requires = Box::default();
        contract.params = if wraps {
            wrapped.into()
        } else {
            Box::default()
        };
        contract.decreases = None;
    }
    Ok(Some(Box::new(checks)))
}

/// The check of a type's invariant, the item `index` (D-2622): a
/// function of a value of the type, whose body is the invariant as an
/// `ensures` clause over its parameter around `""`. MIR lowering turns
/// it into a function that returns the message when the invariant fails,
/// or `""`.
pub(crate) fn check_invariant(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    index: DefIndex,
    item: &ItemDef,
    record: bool,
) -> Result<CheckedItem, Ice> {
    let node = input
        .tree
        .node(item.node)
        .ok_or_else(|| Ice::new("a contract's check without a node"))?;
    // The check of a function's `requires` clauses comes with the
    // function, and an alias's condition has a check of its own, as have
    // an interface function's clauses (D-2861).
    if let Some(refinement) = Refinement::cast(node) {
        return check_refinement(input, own, index, refinement, record);
    }
    if let Some(f) = InterfaceFn::cast(node) {
        return check_interface(input, own, index, item, f, record);
    }
    // The check of a type's constructions: its node is the invariant, or
    // the type for one without an invariant whose fields name refined
    // aliases (D-2719).
    let clause = InvariantClause::cast(node);
    let Some(decl) = TypeDecl::cast(node).or_else(|| {
        clause
            .and_then(|clause| clause.syntax().parent())
            .and_then(TypeDecl::cast)
    }) else {
        return Ok((None, Vec::new(), None));
    };
    let (ty_index, ty_item) = input
        .resolved
        .items
        .iter_enumerated()
        .find(|(_, other)| other.kind == DefKind::Type && other.node == decl.syntax().id())
        .ok_or_else(|| Ice::new("an invariant's check without its type"))?;
    let Some(ItemSig::Type(ty_def)) = own.item(ty_index).map(|i| &i.sig) else {
        return Ok((None, Vec::new(), None));
    };
    let generics = ty_def.generics.clone();
    let types = &input.globals.types;
    let args: Vec<Ty> = generics.params.indices().map(|p| types.param(p)).collect();
    let ty = types.named(input.def_id(ty_index), args);
    let res = input
        .resolved
        .bodies
        .get(&index)
        .ok_or_else(|| Ice::new("an invariant was not resolved"))?;
    // An opaque type's invariant is private to its package and may use
    // its fields; an `exposed` type's follows the rule for functions
    // (D-2337).
    let audience = Audience {
        vis: if ty_def.exposed {
            ty_item.vis
        } else {
            ty_item.vis.min(Vis::Package)
        },
        own_type: (!ty_def.exposed).then(|| input.def_id(ty_index)),
        owner: ty_item.name_span,
        what: "type",
    };
    let span = clause.map_or_else(|| decl.syntax().span(), |c| c.syntax().span());
    let mut cx = BodyCx::new(input, own, res, index, generics, record)?;
    let value_name = cx.synthetic_name("%value");
    let param = cx.new_local(value_name, InferTy::Known(ty), span)?;
    let contract = match clause {
        Some(clause) => cx.invariant(clause, ty)?,
        None => Some(thir::Contract::default()),
    };
    let empty = cx.push(ExprKind::Lit(Lit::Str("".into())), InferTy::STRING, span)?;
    let body = match contract {
        Some(mut contract) => {
            if let Some(clause) = clause {
                let exprs = clause_exprs(&contract);
                cx.check_contract_names(std::iter::once(clause.syntax()), &exprs, audience)?;
            }
            contract.fields = field_refinements(&cx, ty_index, decl)?.into();
            let value = cx.contracted(empty, contract)?;
            cx.finish(value, Ty::STRING)?
        }
        None => None,
    };
    let diags = std::mem::take(&mut cx.diags);
    let facts = cx.facts_out.take();
    let Some(mut body) = body else {
        return Ok((None, diags, facts));
    };
    body.params = vec![param];
    let ctors: Box<[DefId]> = input
        .resolved
        .items
        .iter_enumerated()
        .filter(|(_, other)| other.kind == DefKind::Ctor && other.parent == Some(ty_index))
        .map(|(ctor, _)| input.def_id(ctor))
        .collect();
    Ok((
        Some(thir::Item::Fn(thir::FnDef {
            def: input.def_id(index),
            span,
            native_external: None,
            js_external: None,
            body: Some(body),
            entry: None,
            requires_checks: Vec::new(),
            foreign_checks: None,
            check_of: Some(thir::CheckOf::Invariant(ctors)),
        })),
        diags,
        facts,
    ))
}

/// The refined aliases of the fields of each constructor of the type
/// `ty_index`, declared by `decl`, in the order of the constructors and of
/// their fields (D-2523, D-2555). A named field's path ends with its name,
/// a positional one's with `field N of Ctor` (D-2721).
fn field_refinements(
    cx: &BodyCx<'_>,
    ty_index: DefIndex,
    decl: TypeDecl<'_>,
) -> Result<Vec<thir::FieldRefined>, Ice> {
    use cheby_syntax::ast::{AstToken, TypeBody, VariantFields};
    let input = cx.input;
    let ctors: Vec<DefIndex> = input
        .resolved
        .items
        .iter_enumerated()
        .filter(|(_, other)| other.kind == DefKind::Ctor && other.parent == Some(ty_index))
        .map(|(ctor, _)| ctor)
        .collect();
    let mut out = Vec::new();
    let mut push = |ctor: DefIndex, index: usize, ty, root: String| -> Result<(), Ice> {
        // A field's function values are wrapped where the value is built,
        // not checked by the invariant (D-2820).
        if let Some(refined) = cx.refined(ty, true, &root)?
            && refined.shape.checks_value()
        {
            out.push(thir::FieldRefined {
                ctor: input.def_id(ctor),
                index: u32::try_from(index).map_err(|_| Ice::new("too many fields"))?,
                refined,
            });
        }
        Ok(())
    };
    match decl.body() {
        Some(TypeBody::Variants(list)) => {
            for (variant, &ctor) in list.variants().filter(|v| v.name().is_some()).zip(&ctors) {
                let ctor_name = variant.name().map_or("?", |n| n.text()).to_owned();
                match variant.fields() {
                    Some(VariantFields::Positional(fields)) => {
                        for (i, ty) in fields.types().enumerate() {
                            push(ctor, i, ty, format!("field {i} of {ctor_name}"))?;
                        }
                    }
                    Some(VariantFields::Record(fields)) => {
                        for (i, field) in fields.fields().enumerate() {
                            if let Some(ty) = field.ty() {
                                let name = field.name().map_or("?", |n| n.text()).to_owned();
                                push(ctor, i, ty, name)?;
                            }
                        }
                    }
                    None => {}
                }
            }
        }
        Some(TypeBody::Record(fields)) => {
            if let Some(&ctor) = ctors.first() {
                for (i, field) in fields.fields().enumerate() {
                    if let Some(ty) = field.ty() {
                        let name = field.name().map_or("?", |n| n.text()).to_owned();
                        push(ctor, i, ty, name)?;
                    }
                }
            }
        }
        None => {}
    }
    Ok(out)
}

/// The check of a refined alias's condition, the item `index` (D-2622,
/// D-2675): a function of a value of the aliased type, whose body is the
/// condition as an `ensures` clause over its parameter around `""`, as an
/// invariant's is. The condition is type-checked in every build (D-2340,
/// D-2528), and names only what every place that sees the alias sees
/// (E0083, D-2529). Nothing calls the check yet: the places that a
/// refined alias checks are F11's (D-2523).
fn check_refinement(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    index: DefIndex,
    refinement: Refinement<'_>,
    record: bool,
) -> Result<CheckedItem, Ice> {
    let decl = refinement
        .syntax()
        .parent()
        .and_then(AliasDecl::cast)
        .ok_or_else(|| Ice::new("a refinement outside an alias declaration"))?;
    let (alias_index, alias_item) = input
        .resolved
        .items
        .iter_enumerated()
        .find(|(_, other)| other.kind == DefKind::Alias && other.node == decl.syntax().id())
        .ok_or_else(|| Ice::new("a refinement's check without its alias"))?;
    // An alias with an error, such as a cycle, has no condition to check.
    let Some(ItemSig::Alias(alias)) = own.item(alias_index).map(|i| &i.sig) else {
        return Ok((None, Vec::new(), None));
    };
    let ty = alias.target;
    let res = input
        .resolved
        .bodies
        .get(&index)
        .ok_or_else(|| Ice::new("a refinement was not resolved"))?;
    let audience = Audience {
        vis: alias_item.vis,
        own_type: None,
        owner: alias_item.name_span,
        what: "alias",
    };
    let mut cx = BodyCx::new(input, own, res, index, alias.generics.clone(), record)?;
    let value_name = cx.synthetic_name("%value");
    let param = cx.new_local(value_name, InferTy::Known(ty), refinement.syntax().span())?;
    let checked = cx.binding_clause(
        refinement.pattern(),
        refinement.condition(),
        refinement.message(),
        &InferTy::Known(ty),
        PatSite::Refinement,
    )?;
    let empty = cx.push(
        ExprKind::Lit(Lit::Str("".into())),
        InferTy::STRING,
        refinement.syntax().span(),
    )?;
    let body = match checked {
        Some(ensures) => {
            let contract = thir::Contract {
                ensures: Box::new([ensures]),
                ..thir::Contract::default()
            };
            let exprs = clause_exprs(&contract);
            cx.check_contract_names(std::iter::once(refinement.syntax()), &exprs, audience)?;
            let value = cx.contracted(empty, contract)?;
            cx.finish(value, Ty::STRING)?
        }
        None => None,
    };
    let mut diags = std::mem::take(&mut cx.diags);
    // The pattern is checked as an `ensures` clause's, so E0060 names the
    // place the program wrote. An alias's type parameters take no bounds
    // (D-2679), so E0063's help to add one gives way to the form that works.
    for diag in &mut diags {
        if diag.code == codes::REFUTABLE_PATTERN {
            "refutable pattern in the condition of a refined alias".clone_into(&mut diag.message);
        } else if diag.code == codes::UNSATISFIED_INTERFACE {
            for help in &mut diag.helps {
                if help.message.starts_with("add the bound") {
                    "the type parameters of a refined alias have no bounds (D-2679); refine an \
                     alias of a type that satisfies the interface, such as `List<Int>`"
                        .clone_into(&mut help.message);
                    help.edits.clear();
                    help.fix = false;
                }
            }
        }
    }
    let facts = cx.facts_out.take();
    let Some(mut body) = body else {
        return Ok((None, diags, facts));
    };
    body.params = vec![param];
    Ok((
        Some(thir::Item::Fn(thir::FnDef {
            def: input.def_id(index),
            span: refinement.syntax().span(),
            native_external: None,
            js_external: None,
            body: Some(body),
            entry: None,
            requires_checks: Vec::new(),
            foreign_checks: None,
            check_of: Some(thir::CheckOf::Refinement(input.def_id(alias_index))),
        })),
        diags,
        facts,
    ))
}

/// E0084 at each `ensures` clause of an interface function that returns
/// `Never` (D-2340, D-2861).
fn report_ensures_on_never(cx: &mut BodyCx<'_>, clauses: &[ContractClause<'_>]) {
    for clause in clauses {
        cx.report(
            Diagnostic::new(
                codes::ENSURES_ON_NEVER,
                "a function that returns `Never` cannot have an `ensures` clause",
            )
            .with_primary(
                keyword_span(clause.syntax()),
                "this clause would never be checked",
            )
            .with_note(
                "a function of type `Never` never returns, so there is no result to check \
                 (D-2340)",
            )
            .with_help("remove the clause"),
        );
    }
}

/// The refined aliases an interface function's check holds (D-2526,
/// D-2861): those of the parameters for `requires`, that of the return
/// type for `ensures`.
fn interface_refined(
    cx: &mut BodyCx<'_>,
    f: InterfaceFn<'_>,
    ensures: bool,
) -> Result<(Vec<Option<thir::Refined>>, Option<thir::Refined>), Ice> {
    let mut refined_params = Vec::new();
    let mut refined_ret = None;
    if ensures {
        if let Some(ty) = f.ret_type().and_then(cheby_syntax::ast::RetType::ty) {
            refined_ret = cx.refined(ty, true, "the result")?;
        }
    } else {
        for param in f.params() {
            refined_params.push(match (param.ty(), param.name()) {
                (Some(ty), Some(name)) => {
                    cx.refined(ty, true, cheby_syntax::ast::AstToken::text(name))?
                }
                (Some(ty), None) => cx.refined(ty, true, "the argument")?,
                (None, _) => None,
            });
        }
    }
    Ok((refined_params, refined_ret))
}

/// A check of the interface function `f`, the item `index` (D-2573,
/// D-2861): `<Interface>$<fn>$requires`, whose body holds the `requires`
/// clauses and the refined aliases of the parameters, or
/// `<Interface>$<fn>$ensures`, whose body holds the `ensures` clauses and
/// the refined alias of the return type, around `""`. Its parameters are
/// the function's, then the result for `ensures`, then whether to leave out
/// the clauses that call through `Self`'s dictionary (D-2864). The clauses
/// see the parameters by the interface's names (D-2572), and `Self` is
/// the type parameter whose bound is the interface. They name only what
/// every place that sees the interface sees (E0083, D-2337, D-2574), and an
/// `ensures` clause of a function that returns `Never` is E0084.
fn check_interface(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    index: DefIndex,
    item: &ItemDef,
    f: InterfaceFn<'_>,
    record: bool,
) -> Result<CheckedItem, Ice> {
    let check = InterfaceCheck::of(input.globals.names.get(item.name))
        .ok_or_else(|| Ice::new("an interface function's check with another name"))?;
    let ensures = check == InterfaceCheck::Ensures;
    let (fn_index, fn_item) = input
        .resolved
        .items
        .iter_enumerated()
        .find(|(_, other)| other.kind == DefKind::InterfaceFn && other.node == item.node)
        .ok_or_else(|| Ice::new("an interface function's check without its function"))?;
    let iface_index = fn_item
        .parent
        .ok_or_else(|| Ice::new("an interface function without its interface"))?;
    let iface_item = input
        .resolved
        .item(iface_index)
        .ok_or_else(|| Ice::new("an interface function's interface is missing"))?;
    // A signature with an error was reported with the function.
    let (Some(ItemSig::Fn(sig)), Some(ItemSig::InterfaceFn(fn_sig))) = (
        own.item(index).map(|i| &i.sig),
        own.item(fn_index).map(|i| &i.sig),
    ) else {
        return Ok((None, Vec::new(), None));
    };
    let res = input
        .resolved
        .bodies
        .get(&index)
        .ok_or_else(|| Ice::new("an interface function's clauses were not resolved"))?;
    if res.params.len() != fn_sig.params.len() {
        return Err(Ice::new(
            "an interface function's parameters and its signature have different lengths",
        ));
    }
    let audience = Audience {
        vis: iface_item.vis,
        own_type: None,
        owner: fn_item.name_span,
        what: "interface function",
    };
    let span = fn_item.name_span;
    let ret = fn_sig.ret;
    let mut cx = BodyCx::new(input, own, res, index, sig.generics.clone(), record)?;
    for (&local, param) in res.params.iter().zip(&fn_sig.params) {
        cx.set_local(local, InferTy::Known(param.ty))?;
    }
    let of = thir::CheckOf::Interface {
        iface_fn: input.def_id(fn_index),
        check,
    };
    let made = |body: Body, of: thir::CheckOf| {
        thir::Item::Fn(thir::FnDef {
            def: input.def_id(index),
            span,
            native_external: None,
            js_external: None,
            body: Some(body),
            entry: None,
            requires_checks: Vec::new(),
            foreign_checks: None,
            check_of: Some(of),
        })
    };
    if check.wraps() {
        let body = interface_wrap(&mut cx, f, fn_sig, check, span)?;
        let diags = std::mem::take(&mut cx.diags);
        let facts = cx.facts_out.take();
        return Ok((body.map(|body| made(body, of)), diags, facts));
    }
    let wanted = |clause: &ContractClause<'_>| {
        if ensures {
            matches!(clause, ContractClause::Ensures(_))
        } else {
            matches!(clause, ContractClause::Requires(_))
        }
    };
    let clauses: Vec<ContractClause<'_>> = f.contract().filter(|c| wanted(c)).collect();
    if ensures && ret == Ty::NEVER {
        report_ensures_on_never(&mut cx, &clauses);
    }
    let contract = cx.contract(clauses.iter().copied(), &InferTy::Known(ret))?;
    let (refined_params, refined_ret) = interface_refined(&mut cx, f, ensures)?;
    let contract = with_refined(contract, refined_params, refined_ret).unwrap_or_default();
    let exprs = clause_exprs(&contract);
    cx.check_contract_names(clauses.iter().map(|c| c.syntax()), &exprs, audience)?;
    let mut extra = Vec::new();
    if ensures {
        let name = cx.synthetic_name("%result");
        extra.push(cx.new_local(name, InferTy::Known(ret), span)?);
    }
    let name = cx.synthetic_name("%omit");
    extra.push(cx.new_local(name, InferTy::Known(Ty::BOOL), span)?);
    let empty = cx.push(ExprKind::Lit(Lit::Str("".into())), InferTy::STRING, span)?;
    let value = cx.contracted(empty, contract)?;
    let body = cx.finish(value, Ty::STRING)?;
    let diags = std::mem::take(&mut cx.diags);
    let facts = cx.facts_out.take();
    let Some(mut body) = body else {
        return Ok((None, diags, facts));
    };
    body.params = res.params.iter().copied().chain(extra).collect();
    Ok((Some(made(body, of)), diags, facts))
}

/// The body of the function that wraps the function values of a parameter of
/// the interface function `f`, or of its result (D-2903): the value, its only
/// parameter, in a contract whose one parameter is what the written type
/// wraps. So lowering wraps it as it does the parameters of a function
/// (D-2820), and a wrapper that fails names the type in the interface
/// (D-2821).
fn interface_wrap(
    cx: &mut BodyCx<'_>,
    f: InterfaceFn<'_>,
    sig: &cheby_iface::InterfaceFnSig,
    check: InterfaceCheck,
    span: Span,
) -> Result<Option<Body>, Ice> {
    let missing = || Ice::new("a wrapped parameter its function does not have");
    let (local, ty, written) = if let InterfaceCheck::Wrap(i) = check {
        let i = usize::try_from(i).map_err(|_| missing())?;
        (
            *cx.res.params.get(i).ok_or_else(missing)?,
            sig.params.get(i).ok_or_else(missing)?.ty,
            f.params().nth(i).and_then(Param::ty),
        )
    } else {
        let name = cx.synthetic_name("%result");
        (
            cx.new_local(name, InferTy::Known(sig.ret), span)?,
            sig.ret,
            f.ret_type().and_then(cheby_syntax::ast::RetType::ty),
        )
    };
    let written = written.ok_or_else(missing)?;
    let refined = cx.refined(written, true, "the value")?.and_then(|refined| {
        Some(thir::Refined {
            shape: refined.shape.wrap_part()?,
            ..refined
        })
    });
    let value = cx.push(ExprKind::Local(local), InferTy::Known(ty), span)?;
    let contract = thir::Contract {
        params: Box::new([refined]),
        ..thir::Contract::default()
    };
    let value = cx.contracted(value, contract)?;
    let Some(mut body) = cx.finish(value, ty)? else {
        return Ok(None);
    };
    body.params = vec![local];
    Ok(Some(body))
}

/// The checks of interface functions that the entries of the function
/// packages `body` builds call (D-2576, D-2861), sorted: for each package
/// of an interface for a known type, or of a tuple, the checks of every
/// function of the interface, the functions of the interfaces it embeds
/// included. A package passed for a bound or carried by a `dyn` value was
/// built elsewhere, and its checks were reached there.
pub(crate) fn package_checks(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    body: &Body,
) -> Result<Vec<DefId>, Ice> {
    let mut ifaces = std::collections::BTreeSet::new();
    let mut stack: Vec<&thir::Dict> = Vec::new();
    for expr in &body.exprs {
        stack.extend(thir::held_dicts(&expr.kind));
    }
    while let Some(dict) = stack.pop() {
        match dict {
            thir::Dict::Impl { iface, fns, .. } => {
                ifaces.insert(*iface);
                stack.extend(fns.iter().flat_map(|f| f.dicts.iter()));
            }
            thir::Dict::Tuple { iface, elems, .. } => {
                ifaces.insert(*iface);
                stack.extend(elems.iter());
            }
            thir::Dict::Embedded { of, iface } => {
                ifaces.insert(*iface);
                stack.push(of);
            }
            thir::Dict::Param { .. } | thir::Dict::Dyn { .. } => {}
        }
    }
    let mut out = std::collections::BTreeSet::new();
    let lookup = |d: DefId| input.item(own, d).ok();
    for iface in ifaces {
        for f in cheby_iface::declared_interface_fns(iface, &lookup)? {
            let ItemSig::InterfaceFn(sig) = &input.item(own, f)?.sig else {
                continue;
            };
            let Some(contract) = &sig.contract else {
                continue;
            };
            let wraps = contract.wraps.iter().map(|&(_, wrap)| Some(wrap));
            for name in [contract.check, contract.ensures_check, contract.result_wrap]
                .into_iter()
                .chain(wraps)
                .flatten()
            {
                out.insert(check_def(input, own, f.module, name)?);
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// The check named `name` of the module `module`.
fn check_def(
    input: &TypesInput<'_>,
    own: &ModuleInterface,
    module: ModuleId,
    name: cheby_iface::Name,
) -> Result<DefId, Ice> {
    let iface = if module == input.module {
        own
    } else {
        input
            .deps
            .get(module)
            .ok_or_else(|| Ice::new("an interface's check in a module the checker cannot see"))?
    };
    iface
        .items
        .iter_enumerated()
        .find(|(_, item)| item.kind == DefKind::Check && item.name == name)
        .map(|(index, _)| DefId::new(module, index))
        .ok_or_else(|| Ice::new("an interface function's check missing from its module"))
}
