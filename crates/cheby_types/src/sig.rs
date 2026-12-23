//! Signatures (C2): every item's [`ItemSig`] and the module's interface.
//!
//! Only declarations are read, never bodies, so editing a body never
//! changes the interface or its hash (B8, D-246, D-460).
//!
//! - Functions declare every parameter type, and an omitted return type
//!   means `Nil` (D-011, D-083). Bounds name interfaces (§8.4, E0052).
//!   Every top-level `main` must have the signature of an entry point
//!   (E0050, D-448).
//! - Types: generics without bounds, constructors in declaration order,
//!   the single-variant shorthand (D-082), `exposed`, and external types
//!   without a body (§12.5.3).
//! - Aliases are expanded wherever they are used (§4.4); their own errors
//!   (E0070) are reported here.
//! - Constants carry their declared type (D-121). Interfaces carry their
//!   embeddings and functions, whose `Self` is `ParamIdx` 0 (D-063).
//!
//! A function, alias or constant whose written types have an error becomes
//! [`ItemSig::Error`], so its uses are silent, and so does a function
//! whose bound fails to lower. A constructor or an interface function
//! keeps its shape, with [`Ty::ERROR`] in place of the erroneous types
//! (D-490).
//!
//! The module-wide checks run at the end: object safety of every `dyn I`
//! written in a signature (E0064), declaration checks (`decl`) and
//! interface declarations (`ifaces`).

use cheby_diag::{Diagnostic, Span, codes};
use cheby_iface::{
    Capability, ConstSig, ContractSig, CtorFields, CtorSig, DefId, DefIndex, DefKind, FnSig,
    GenericParam, Generics, Ice, IfaceItem, IndexVec, InterfaceCheck, InterfaceDef, InterfaceFnSig,
    InvariantSig, ItemSig, JsKernel, ModuleInterface, Name, PackageId, ParamIdx, ParamSig,
    RefinementSig, Ty, TyKind, TypeDef, TypeDefKind, TypeHooks, builtin, checked_fn,
    interface_hash, sym,
};
use cheby_resolve::{ItemDef, Res, check_name};
use cheby_syntax::SyntaxKind;
use cheby_syntax::ast::{
    AliasDecl, AstNode, AstToken, ContractClause, FnDecl, InterfaceFn, InvariantClause, Item,
    Param, RecordField, RecordFieldList, Refinement, RetType, Type, TypeDecl, Variant,
    VariantFields,
};

use crate::infer::contains_error;
use crate::lower_ty::{IfaceSite, TyLowering, WrittenDyn, plain_generics};
use crate::{TypesInput, decl, ifaces};

/// Lowers every item's signature and returns the module's interface, with
/// its hash (B8). Items are in `DefIndex` order, private ones included.
///
/// # Errors
///
/// An [`Ice`] if the resolution and the tree disagree, or a path was not
/// resolved.
pub fn build_interface(input: &TypesInput<'_>) -> Result<(ModuleInterface, Vec<Diagnostic>), Ice> {
    let resolved = input.resolved;
    let mut children: Vec<Vec<DefIndex>> = vec![Vec::new(); resolved.items.len()];
    for (index, item) in resolved.items.iter_enumerated() {
        if let Some(parent) = item.parent {
            let siblings = usize::try_from(parent.as_u32())
                .ok()
                .and_then(|p| children.get_mut(p))
                .ok_or_else(|| Ice::new("an item's parent is missing"))?;
            siblings.push(index);
        }
    }
    let mut cx = SigCx {
        input,
        lowering: TyLowering {
            input,
            paths: &resolved.sig_paths,
        },
        children: &children,
        diags: Vec::new(),
        dyns: Vec::new(),
    };
    let mut items = Vec::with_capacity(resolved.items.len());
    for (index, item) in resolved.items.iter_enumerated() {
        let sig = cx.item_sig(index, item)?;
        items.push(iface_item(item, sig));
    }
    let SigCx {
        mut diags, dyns, ..
    } = cx;
    let mut iface = ModuleInterface::new(input.module, input.package, IndexVec::from_raw(items)?)?;
    iface.hash = Some(interface_hash(
        &iface,
        &input.deps,
        input.modules,
        input.globals,
    )?);
    for (def, span) in dyns {
        if let Some(diag) = ifaces::check_object_safe(input, &iface, def, span)? {
            diags.push(diag);
        }
    }
    diags.extend(decl::check_decls(input, &iface)?);
    diags.extend(ifaces::check_interface_decls(input, &iface)?);
    Ok((iface, diags))
}

fn iface_item(item: &ItemDef, sig: ItemSig) -> IfaceItem {
    IfaceItem {
        name: item.name,
        kind: item.kind,
        vis: item.vis,
        parent: item.parent,
        span: Some(item.name_span),
        targets: item.attrs.targets,
        deprecated: item.attrs.deprecated.clone(),
        sig,
    }
}

/// The state of [`build_interface`].
struct SigCx<'a> {
    input: &'a TypesInput<'a>,
    lowering: TyLowering<'a>,
    /// The constructors of each type and the functions of each interface,
    /// in declaration order, by parent index.
    children: &'a [Vec<DefIndex>],
    diags: Vec<Diagnostic>,
    /// Every `dyn I` written in a signature, checked at the end.
    dyns: Vec<WrittenDyn>,
}

impl<'a> SigCx<'a> {
    fn item_sig(&mut self, index: DefIndex, item: &ItemDef) -> Result<ItemSig, Ice> {
        match item.kind {
            DefKind::Fn => self.fn_sig(item),
            DefKind::Test => Ok(ItemSig::Test),
            DefKind::Type => self.type_def(index, item),
            DefKind::Ctor => self.ctor_sig(index, item),
            DefKind::Alias => self.alias_def(index, item),
            DefKind::Const => self.const_sig(item),
            DefKind::Interface => self.interface_def(index, item),
            DefKind::InterfaceFn => self.interface_fn_sig(item),
            DefKind::Check => self.check_sig(item),
        }
    }

    /// The signature of a contract's check (D-2622): a function's
    /// parameters, or a value of a type with an invariant, and `String`,
    /// the message of the clause that fails or `""`. Its errors are the
    /// function's or the type's, reported with them.
    fn check_sig(&mut self, item: &ItemDef) -> Result<ItemSig, Ice> {
        let node = self
            .input
            .tree
            .node(item.node)
            .ok_or_else(|| Ice::new("a contract's check without a node"))?;
        if let Some(decl) = FnDecl::cast(node) {
            let sig = lower_fn_sig(self.input, decl, &mut Vec::new())?;
            if sig.has_error(self.input) {
                return Ok(ItemSig::Error);
            }
            let check = check_fn_sig(sig.generics, sig.params.into());
            // The function that checks the clauses, then calls the function,
            // returns its result (D-2952).
            let calls = checked_fn(self.input.globals.names.get(item.name)).is_some();
            return Ok(ItemSig::Fn(if calls {
                FnSig {
                    ret: sig.ret,
                    ..check
                }
            } else {
                check
            }));
        }
        if let Some(f) = InterfaceFn::cast(node) {
            return self.interface_check_sig(item, f);
        }
        if let Some(decl) = Refinement::cast(node)
            .and_then(|refinement| refinement.syntax().parent())
            .and_then(AliasDecl::cast)
        {
            return self.refinement_check_sig(decl);
        }
        // The node of an invariant's check is its clause, and that of the
        // check of a type without one is the type (D-2719).
        let decl = TypeDecl::cast(node)
            .or_else(|| {
                InvariantClause::cast(node)
                    .and_then(|clause| clause.syntax().parent())
                    .and_then(TypeDecl::cast)
            })
            .ok_or_else(|| Ice::new("a contract's check of neither a function nor a type"))?;
        let ty_index = self
            .input
            .resolved
            .items
            .iter_enumerated()
            .find_map(|(index, other)| {
                (other.kind == DefKind::Type && other.node == decl.syntax().id()).then_some(index)
            })
            .ok_or_else(|| Ice::new("an invariant's check without its type"))?;
        let generics = plain_generics(self.input, decl.type_params())?;
        let types = &self.input.globals.types;
        let args: Vec<Ty> = generics.params.indices().map(|p| types.param(p)).collect();
        let ty = types.named(self.input.def_id(ty_index), args);
        let params = Box::new([ParamSig {
            name: self.input.globals.names.intern("value"),
            ty,
        }]);
        Ok(ItemSig::Fn(check_fn_sig(generics, params)))
    }

    /// The signature of a check of an interface function `f` (D-2861):
    /// generic over `Self` with the interface as its bound, whose
    /// dictionary is that of the type that meets the interface, then the
    /// function's parameters, then for the check of its `ensures` clauses
    /// its result, then whether to leave out the clauses that call through
    /// `Self`'s dictionary (D-2574, D-2864). It returns `""`: a failed
    /// check panics itself, at the interface (D-2862). A function that wraps
    /// a parameter or the result takes that value alone and returns it
    /// (D-2903).
    fn interface_check_sig(&mut self, item: &ItemDef, f: InterfaceFn<'_>) -> Result<ItemSig, Ice> {
        let fn_item = self
            .input
            .resolved
            .items
            .iter()
            .find(|other| other.kind == DefKind::InterfaceFn && other.node == item.node)
            .ok_or_else(|| Ice::new("an interface function's check without its function"))?;
        let iface = fn_item
            .parent
            .ok_or_else(|| Ice::new("an interface function without its interface"))?;
        let lowering = TyLowering {
            input: self.input,
            paths: &self.input.resolved.sig_paths,
        };
        let names = &self.input.globals.names;
        let mut params = Vec::new();
        for param in f.params() {
            let name = intern_or_underscore(self.input, param.name().map(AstToken::text));
            let ty = match param.ty() {
                Some(ty) => lowering.lower_sig(ty, &mut Vec::new(), &mut Vec::new())?,
                None => Ty::ERROR,
            };
            params.push(ParamSig { name, ty });
        }
        let check = InterfaceCheck::of(names.get(item.name))
            .ok_or_else(|| Ice::new("an interface function's check with another name"))?;
        if matches!(check, InterfaceCheck::Ensures | InterfaceCheck::WrapResult) {
            let ret = lowering.ret_sig(f.ret_type(), &mut Vec::new(), &mut Vec::new())?;
            params.push(ParamSig {
                name: names.intern("result"),
                ty: ret,
            });
        }
        let wrapped = match check {
            InterfaceCheck::Wrap(i) => usize::try_from(i).ok(),
            InterfaceCheck::WrapResult => params.len().checked_sub(1),
            InterfaceCheck::Requires | InterfaceCheck::Ensures => None,
        };
        let ret = if check.wraps() {
            let param = wrapped
                .filter(|&i| i < params.len())
                .map(|i| params.swap_remove(i))
                .ok_or_else(|| Ice::new("a wrapped parameter its function does not have"))?;
            let ty = param.ty;
            params = vec![param];
            ty
        } else {
            params.push(ParamSig {
                name: names.intern("omit"),
                ty: Ty::BOOL,
            });
            Ty::STRING
        };
        if params
            .iter()
            .any(|p| contains_error(&self.input.globals.types, p.ty))
        {
            return Ok(ItemSig::Error);
        }
        let mut generic = IndexVec::new();
        generic.push(GenericParam {
            name: sym::SELF_TY,
            bounds: Box::new([self.input.def_id(iface)]),
        })?;
        Ok(ItemSig::Fn(FnSig {
            ret,
            ..check_fn_sig(Generics { params: generic }, params.into())
        }))
    }

    /// The signature of the check of the refined alias `decl`'s condition
    /// (D-2675): a value of the aliased type, and `String`, as an
    /// invariant's. The alias's errors are reported with the alias.
    fn refinement_check_sig(&mut self, decl: AliasDecl<'_>) -> Result<ItemSig, Ice> {
        let alias_index = self
            .input
            .resolved
            .items
            .iter_enumerated()
            .find_map(|(index, other)| {
                (other.kind == DefKind::Alias && other.node == decl.syntax().id()).then_some(index)
            })
            .ok_or_else(|| Ice::new("a refinement's check without its alias"))?;
        let Some(alias) =
            self.lowering
                .alias_def(alias_index, decl, &mut Vec::new(), &mut Vec::new())?
        else {
            return Ok(ItemSig::Error);
        };
        let params = Box::new([ParamSig {
            name: self.input.globals.names.intern("value"),
            ty: alias.target,
        }]);
        Ok(ItemSig::Fn(check_fn_sig(alias.generics, params)))
    }

    /// The contract of the function `decl` in its interface (D-2340,
    /// D-2622): the clauses' texts and, with `requires` clauses, the name
    /// of their check.
    fn contract_sig(&self, decl: FnDecl<'_>, item: &ItemDef) -> Option<Box<ContractSig>> {
        let mut contract = ContractSig::default();
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        for clause in decl.contract() {
            let text = clause_text(clause.syntax());
            match clause {
                ContractClause::Requires(_) => requires.push(text),
                ContractClause::Ensures(_) => ensures.push(text),
                ContractClause::Decreases(_) => contract.decreases = Some(text),
                // Reported by the parser (D-2583).
                ContractClause::Invariant(_) => {}
            }
        }
        // The check of the `requires` clauses, which item collection made
        // for them or for the refined aliases of the parameters (D-2622,
        // D-2719).
        let names = &self.input.globals.names;
        let check = names.intern(&check_name(names.get(item.name), "requires"));
        let has_check = self
            .input
            .resolved
            .items
            .iter()
            .any(|other| other.kind == DefKind::Check && other.node == item.node);
        if requires.is_empty() && ensures.is_empty() && contract.decreases.is_none() && !has_check {
            return None;
        }
        if has_check {
            contract.check = Some(check);
        }
        contract.requires = requires.into();
        contract.ensures = ensures.into();
        Some(Box::new(contract))
    }

    fn item_node(&self, item: &ItemDef) -> Result<Item<'a>, Ice> {
        self.input
            .tree
            .node(item.node)
            .and_then(Item::cast)
            .ok_or_else(|| Ice::new("an item's node is not an item"))
    }

    fn children_of(&self, index: DefIndex) -> Result<&[DefIndex], Ice> {
        usize::try_from(index.as_u32())
            .ok()
            .and_then(|i| self.children.get(i))
            .map(Vec::as_slice)
            .ok_or_else(|| Ice::new("an item without a children list"))
    }

    fn lower(&mut self, ty: Option<Type<'_>>) -> Result<Ty, Ice> {
        match ty {
            Some(ty) => self.lowering.lower_sig(ty, &mut self.diags, &mut self.dyns),
            // A missing type is a syntax error (E0020).
            None => Ok(Ty::ERROR),
        }
    }

    fn fn_sig(&mut self, item: &ItemDef) -> Result<ItemSig, Ice> {
        let decl = fn_decl(self.input, item)?;
        let sig = lower_fn_sig_into(self.input, decl, &mut self.diags, &mut self.dyns)?;
        if item.name == sym::MAIN && !main_ok(self.input, &sig, item, &mut self.diags) {
            return Ok(ItemSig::Error);
        }
        if sig.has_error(self.input) {
            return Ok(ItemSig::Error);
        }
        let clamped = clamped_params(&sig.params, item);
        let initializer = self.constructor(item.attrs.initializer);
        let call_site = self.constructor(item.attrs.call_site);
        let contract = self.contract_sig(decl, item);
        // A function whose result is checked or wrapped, or whose arguments
        // are wrapped, is called through the body that does so, never its
        // kernel (D-2769, D-2820, D-2899).
        let checked = crate::refine::external_is_checked(self.input, decl)?
            || contract.as_ref().is_some_and(|c| !c.ensures.is_empty());
        Ok(ItemSig::Fn(FnSig {
            generics: sig.generics,
            params: sig.params.into(),
            ret: sig.ret,
            clamped,
            initializer,
            call_site_counts: call_site.is_some() && item.attrs.call_site_counts,
            call_site,
            kernel: self.kernel(item).filter(|_| !checked),
            js_kernel: self.js_kernel(item).filter(|_| !checked),
            capability: self.capability(item),
            contract,
            // Found from the bodies once they are checked (D-2780).
            reach: None,
        }))
    }

    /// The native symbol a caller may call in place of the wrapper
    /// ([`FnSig::kernel`]): a std function's `@external(native, …)` without
    /// `@std_context` or `@blocking`, whose kernel takes exactly the
    /// function's parameters. Read from the attributes only, like the
    /// rest of the signature (D-246).
    fn kernel(&self, item: &ItemDef) -> Option<Box<str>> {
        if self.input.package != PackageId::STD || item.attrs.std_context || item.attrs.blocking {
            return None;
        }
        item.attrs
            .native_external()
            .map(|(symbol, _)| symbol.into())
    }

    /// The JS kernel a caller calls in place of the wrapper on `js`
    /// ([`FnSig::js_kernel`]): a std function's `@external(js, …)`.
    fn js_kernel(&self, item: &ItemDef) -> Option<Box<JsKernel>> {
        if self.input.package != PackageId::STD {
            return None;
        }
        item.attrs.js_external().map(|(file, name, _)| {
            Box::new(JsKernel {
                file: file.into(),
                name: name.into(),
                is_async: item.attrs.is_async,
            })
        })
    }

    /// The capability of a std function's `@std_capability` (D-2503),
    /// which the resolver accepts only in std ([`FnSig::capability`]).
    fn capability(&self, item: &ItemDef) -> Option<Capability> {
        if self.input.package != PackageId::STD {
            return None;
        }
        item.attrs.capability.map(|(capability, _)| capability)
    }

    /// The constructor named by `@std_initializer(constructor)` (D-1599)
    /// or `@std_call_site(constructor)` (D-1628) on an item, when it names
    /// a function of the module: the resolver has reported a name that
    /// does not (E0042), and such a function records none.
    /// `decl::initializer` and `decl::call_site` check the constructor's
    /// shape.
    fn constructor(&self, attr: Option<(Name, Span)>) -> Option<Name> {
        let (name, _) = attr?;
        self.input
            .resolved
            .items
            .iter()
            .any(|f| f.kind == DefKind::Fn && f.name == name)
            .then_some(name)
    }

    fn type_def(&mut self, index: DefIndex, item: &ItemDef) -> Result<ItemSig, Ice> {
        let Item::Type(decl) = self.item_node(item)? else {
            return Err(Ice::new("a type item's node is not a type declaration"));
        };
        let generics = plain_generics(self.input, decl.type_params())?;
        // A type without a body is an external type, whose values are
        // foreign handles (§12.5.3); its `@external` is optional.
        let kind = match decl.body() {
            None => TypeDefKind::External,
            Some(_) => TypeDefKind::Adt {
                ctors: self.children_of(index)?.into(),
            },
        };
        let hooks = item.attrs.hooks.map(|[equal, hash, debug]| TypeHooks {
            equal: equal.0,
            hash: hash.0,
            debug: debug.0,
        });
        // The invariant of a type with a body, whose check
        // item collection made (D-2622).
        let invariant = decl
            .invariant()
            .filter(|_| decl.body().is_some())
            .map(|clause| {
                let names = &self.input.globals.names;
                Box::new(InvariantSig {
                    text: clause_text(clause.syntax()),
                    check: names.intern(&check_name(names.get(item.name), "invariant")),
                })
            });
        // The check of every construction, which item collection made for
        // the invariant or for the refined aliases of the fields (D-2719).
        let names = &self.input.globals.names;
        let check_text = check_name(names.get(item.name), "invariant");
        let check = self
            .input
            .resolved
            .items
            .iter()
            .any(|other| {
                other.kind == DefKind::Check && names.get(other.name) == check_text.as_str()
            })
            .then(|| names.intern(&check_text));
        Ok(ItemSig::Type(TypeDef {
            generics,
            kind,
            exposed: decl.is_exposed(),
            home: None,
            hooks,
            invariant,
            check,
        }))
    }

    fn ctor_sig(&mut self, index: DefIndex, item: &ItemDef) -> Result<ItemSig, Ice> {
        let ty = item
            .parent
            .ok_or_else(|| Ice::new("a constructor without a type"))?;
        let tag = self
            .children_of(ty)?
            .iter()
            .position(|&c| c == index)
            .and_then(|tag| u32::try_from(tag).ok())
            .ok_or_else(|| Ice::new("a constructor missing from its type"))?;
        let node = self
            .input
            .tree
            .node(item.node)
            .ok_or_else(|| Ice::new("a constructor without a node"))?;
        let (fields, written) = if let Some(variant) = Variant::cast(node) {
            match variant.fields() {
                None => (CtorFields::Unit, Vec::new()),
                Some(VariantFields::Positional(list)) => {
                    let mut tys = Vec::new();
                    let mut written = Vec::new();
                    for field in list.types() {
                        tys.push(self.lower(Some(field))?);
                        written.push(Some(field));
                    }
                    (CtorFields::Positional(tys.into()), written)
                }
                Some(VariantFields::Record(list)) => {
                    let written = list.fields().map(RecordField::ty).collect();
                    (self.named_fields(list)?, written)
                }
            }
        } else if let Some(list) = RecordFieldList::cast(node) {
            // The single-variant shorthand (§4.3.3, D-082).
            let written = list.fields().map(RecordField::ty).collect();
            (self.named_fields(list)?, written)
        } else {
            return Err(Ice::new("a constructor's node is not a variant"));
        };
        // The fields whose function values a construction wraps (D-2820).
        let mut wraps = Vec::new();
        for (i, ty) in (0_u32..).zip(written) {
            let Some(ty) = ty else { continue };
            if let Some(wrap) =
                crate::refine::shape_of(self.input, ty, &self.input.resolved.sig_paths)?
                    .and_then(|shape| shape.wrap_part())
            {
                wraps.push((i, wrap));
            }
        }
        Ok(ItemSig::Ctor(CtorSig {
            ty,
            tag,
            fields,
            wraps: wraps.into(),
        }))
    }

    fn named_fields(&mut self, list: RecordFieldList<'_>) -> Result<CtorFields, Ice> {
        let mut fields = Vec::new();
        for field in list.fields() {
            let name = intern_or_underscore(self.input, field.name().map(AstToken::text));
            let ty = self.lower(field.ty())?;
            fields.push((name, ty));
        }
        Ok(CtorFields::Named(fields.into()))
    }

    fn alias_def(&mut self, index: DefIndex, item: &ItemDef) -> Result<ItemSig, Ice> {
        let Item::Alias(decl) = self.item_node(item)? else {
            return Err(Ice::new("an alias item's node is not an alias declaration"));
        };
        let Some(mut def) =
            self.lowering
                .alias_def(index, decl, &mut self.diags, &mut self.dyns)?
        else {
            return Ok(ItemSig::Error);
        };
        // A refined alias's condition, whose check item collection made,
        // and the refined aliases its definition names (D-2528, D-2675).
        def.refinement = decl.refinement().map(|refinement| {
            let names = &self.input.globals.names;
            Box::new(RefinementSig {
                text: clause_text(refinement.syntax()),
                check: names.intern(&check_name(names.get(item.name), "where")),
            })
        });
        let mut refined = Vec::new();
        if let Some(ty) = decl.ty() {
            refined_in(self.input, ty, &mut refined, &mut vec![index])?;
            // Where they stand, for the places that write the alias
            // (D-2718).
            def.shape = crate::refine::alias_shape(self.input, index, ty)?;
        }
        def.refined = refined.into();
        Ok(ItemSig::Alias(def))
    }

    fn const_sig(&mut self, item: &ItemDef) -> Result<ItemSig, Ice> {
        let Item::Const(decl) = self.item_node(item)? else {
            return Err(Ice::new(
                "a constant item's node is not a constant declaration",
            ));
        };
        let ty = self.lower(decl.ty())?;
        if contains_error(&self.input.globals.types, ty) {
            return Ok(ItemSig::Error);
        }
        Ok(ItemSig::Const(ConstSig { ty }))
    }

    fn interface_def(&mut self, index: DefIndex, item: &ItemDef) -> Result<ItemSig, Ice> {
        let Item::Interface(decl) = self.item_node(item)? else {
            return Err(Ice::new("an interface item's node is not an interface"));
        };
        let mut embeds = Vec::new();
        if let Some(bounds) = decl.bounds() {
            for iface in bounds.interfaces() {
                if let Some(def) =
                    self.lowering
                        .interface(iface, IfaceSite::Embed, &mut self.diags)?
                {
                    embeds.push(def);
                }
            }
        }
        Ok(ItemSig::Interface(InterfaceDef {
            embeds: embeds.into(),
            fns: self.children_of(index)?.into(),
        }))
    }

    fn interface_fn_sig(&mut self, item: &ItemDef) -> Result<ItemSig, Ice> {
        let f = self
            .input
            .tree
            .node(item.node)
            .and_then(InterfaceFn::cast)
            .ok_or_else(|| Ice::new("an interface function's node is not one"))?;
        // Each parameter has a name (D-2572). One written without a name is
        // a syntax error (D-2809), and `_` stands for its name here.
        let mut params = Vec::new();
        for param in f.params() {
            let name = intern_or_underscore(self.input, param.name().map(AstToken::text));
            let ty = self.lower(param.ty())?;
            params.push(ParamSig { name, ty });
        }
        // A missing return type means `Nil` (D-083).
        let ret = self
            .lowering
            .ret_sig(f.ret_type(), &mut self.diags, &mut self.dyns)?;
        Ok(ItemSig::InterfaceFn(InterfaceFnSig {
            params: params.into(),
            ret,
            contract: self.interface_contract_sig(f, item)?,
        }))
    }

    /// The contract of the interface function `f` in its interface (D-2573,
    /// D-2861): the clauses' texts and the names of the checks that item
    /// collection made for them or for the refined aliases of the signature,
    /// with those that wrap the function values of a parameter or of the
    /// result, where its shape has any (D-2903). A `decreases` clause, an
    /// error there (D-2583), is left out.
    fn interface_contract_sig(
        &self,
        f: InterfaceFn<'_>,
        item: &ItemDef,
    ) -> Result<Option<Box<ContractSig>>, Ice> {
        let mut contract = ContractSig::default();
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        let mut wraps = Vec::new();
        for clause in f.contract() {
            let text = clause_text(clause.syntax());
            match clause {
                ContractClause::Requires(_) => requires.push(text),
                ContractClause::Ensures(_) => ensures.push(text),
                ContractClause::Decreases(_) | ContractClause::Invariant(_) => {}
            }
        }
        let names = &self.input.globals.names;
        for other in &self.input.resolved.items {
            if other.kind != DefKind::Check || other.node != item.node {
                continue;
            }
            let written = match InterfaceCheck::of(names.get(other.name)) {
                Some(InterfaceCheck::Ensures) => {
                    contract.ensures_check = Some(other.name);
                    continue;
                }
                Some(InterfaceCheck::Requires) => {
                    contract.check = Some(other.name);
                    continue;
                }
                Some(InterfaceCheck::Wrap(i)) => usize::try_from(i)
                    .ok()
                    .and_then(|i| f.params().nth(i))
                    .and_then(Param::ty)
                    .map(|ty| (Some(i), ty)),
                Some(InterfaceCheck::WrapResult) => {
                    f.ret_type().and_then(RetType::ty).map(|ty| (None, ty))
                }
                None => return Err(Ice::new("an interface function's check with another name")),
            };
            let Some((param, ty)) = written else {
                return Err(Ice::new(
                    "a wrapped type the interface function does not have",
                ));
            };
            let paths = &self.input.resolved.sig_paths;
            if !crate::refine::shape_of(self.input, ty, paths)?.is_some_and(|s| s.wraps_functions())
            {
                continue;
            }
            match param {
                Some(param) => wraps.push((param, other.name)),
                None => contract.result_wrap = Some(other.name),
            }
        }
        if requires.is_empty()
            && ensures.is_empty()
            && contract.check.is_none()
            && contract.ensures_check.is_none()
            && wraps.is_empty()
            && contract.result_wrap.is_none()
        {
            return Ok(None);
        }
        contract.requires = requires.into();
        contract.ensures = ensures.into();
        contract.wraps = wraps.into();
        Ok(Some(Box::new(contract)))
    }
}

fn intern_or_underscore(input: &TypesInput<'_>, text: Option<&str>) -> Name {
    text.map_or(sym::UNDERSCORE, |t| input.globals.names.intern(t))
}

/// A function's signature as written, lowered.
pub(crate) struct LoweredFnSig {
    pub generics: Generics,
    pub params: Vec<ParamSig>,
    pub ret: Ty,
    /// The written return type, if any.
    pub ret_span: Option<Span>,
    /// The `(…)` parameter list.
    pub param_list_span: Option<Span>,
    /// The `<…>` type parameter list, if written.
    pub type_params_span: Option<Span>,
    /// The type parameters with a bound that failed to lower (already
    /// reported). They are missing that bound in `generics`.
    pub bound_errors: Vec<ParamIdx>,
}

impl LoweredFnSig {
    /// Whether any part has an error, already reported. A bound that failed
    /// to lower counts: the function's interface would otherwise promise
    /// less than it was written with.
    pub(crate) fn has_error(&self, input: &TypesInput<'_>) -> bool {
        let types = &input.globals.types;
        !self.bound_errors.is_empty()
            || self.params.iter().any(|p| contains_error(types, p.ty))
            || contains_error(types, self.ret)
    }
}

/// The signature of a contract's check over `params` (D-2622).
fn check_fn_sig(generics: Generics, params: Box<[ParamSig]>) -> FnSig {
    FnSig {
        generics,
        params,
        ret: Ty::STRING,
        clamped: Box::new([]),
        initializer: None,
        call_site: None,
        call_site_counts: false,
        kernel: None,
        js_kernel: None,
        capability: None,
        contract: None,
        reach: None,
    }
}

/// The refined aliases that the written type `ty` names, directly or
/// through other aliases, appended to `out` once each, an alias
/// before the ones its definition names (D-2529, D-2675). `seen`
/// holds this module's aliases already walked, which also stops a
/// cycle, reported elsewhere (E0070).
pub(crate) fn refined_in(
    input: &TypesInput<'_>,
    ty: Type<'_>,
    out: &mut Vec<DefId>,
    seen: &mut Vec<DefIndex>,
) -> Result<(), Ice> {
    for node in ty.syntax().descendants() {
        if node.kind() != SyntaxKind::PATH {
            continue;
        }
        let Some(Res::Def(def)) = input.resolved.sig_paths.get(&node.id()).copied() else {
            continue;
        };
        if def.module == input.module {
            let Some(item) = input.resolved.item(def.index) else {
                continue;
            };
            let Some(Item::Alias(decl)) = input.tree.node(item.node).and_then(Item::cast) else {
                continue;
            };
            if decl.refinement().is_some() && !out.contains(&def) {
                out.push(def);
            }
            if seen.contains(&def.index) {
                continue;
            }
            seen.push(def.index);
            if let Some(inner) = decl.ty() {
                refined_in(input, inner, out, seen)?;
            }
        } else if let Some(IfaceItem {
            sig: ItemSig::Alias(alias),
            ..
        }) = input.deps.item(def)
        {
            let own = alias.refinement.is_some().then_some(def);
            for refined in own.into_iter().chain(alias.refined.iter().copied()) {
                if !out.contains(&refined) {
                    out.push(refined);
                }
            }
        }
    }
    Ok(())
}

/// The text of a clause as an interface holds it, from its keyword: its
/// lines, each trimmed,
/// joined by one space, so a clause that `cheby fmt` lays out again keeps
/// its text (D-2630).
pub(crate) fn clause_text(node: cheby_syntax::SyntaxNode<'_>) -> Box<str> {
    node.text()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

/// The function declaration of item `item`.
pub(crate) fn fn_decl<'t>(input: &TypesInput<'t>, item: &ItemDef) -> Result<FnDecl<'t>, Ice> {
    input
        .tree
        .node(item.node)
        .and_then(FnDecl::cast)
        .ok_or_else(|| Ice::new("a function item's node is not a function declaration"))
}

/// Lowers a top-level function's written signature. Errors go to `diags`.
/// `dyn` types are not checked for object safety here; that happens once,
/// in [`build_interface`].
pub(crate) fn lower_fn_sig(
    input: &TypesInput<'_>,
    decl: FnDecl<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Result<LoweredFnSig, Ice> {
    lower_fn_sig_into(input, decl, diags, &mut Vec::new())
}

fn lower_fn_sig_into(
    input: &TypesInput<'_>,
    decl: FnDecl<'_>,
    diags: &mut Vec<Diagnostic>,
    dyns: &mut Vec<WrittenDyn>,
) -> Result<LoweredFnSig, Ice> {
    let lowering = TyLowering {
        input,
        paths: &input.resolved.sig_paths,
    };
    let mut params_out = Vec::new();
    let mut bound_errors = Vec::new();
    if let Some(list) = decl.type_params() {
        for param in list.params() {
            let name = intern_or_underscore(input, param.name().map(AstToken::text));
            let mut bounds = Vec::new();
            if let Some(list) = param.bounds() {
                for iface in list.interfaces() {
                    if let Some(def) = lowering.interface(iface, IfaceSite::Bound, diags)? {
                        bounds.push(def);
                    } else {
                        let index = u32::try_from(params_out.len())
                            .map_err(|_| Ice::new("too many type parameters"))?;
                        bound_errors.push(ParamIdx::from_u32(index));
                    }
                }
            }
            params_out.push(GenericParam {
                name,
                bounds: bounds.into(),
            });
        }
    }
    let generics = Generics {
        params: IndexVec::from_raw(params_out)?,
    };
    let mut params = Vec::new();
    for param in decl.params() {
        let name = intern_or_underscore(input, param.name().map(AstToken::text));
        let ty = match param.ty() {
            Some(ty) => lowering.lower_sig(ty, diags, dyns)?,
            // A missing type is a syntax error (E0020).
            None => Ty::ERROR,
        };
        params.push(ParamSig { name, ty });
    }
    let ret_type = decl.ret_type();
    let ret = lowering.ret_sig(ret_type, diags, dyns)?;
    Ok(LoweredFnSig {
        generics,
        params,
        ret,
        ret_span: ret_type.and_then(RetType::ty).map(Type::significant_span),
        param_list_span: decl.param_list().map(AstNode::significant_span),
        type_params_span: decl.type_params().map(AstNode::significant_span),
        bound_errors,
    })
}

/// The indexes of the parameters named by `@std_clamped(…)`, sorted and
/// without duplicates (D-298, D-303). The resolver has checked that each
/// name is a parameter; a name that is not is skipped.
fn clamped_params(params: &[ParamSig], item: &ItemDef) -> Box<[u32]> {
    let mut indexes: Vec<u32> = item
        .attrs
        .clamped
        .iter()
        .filter_map(|&(name, _)| params.iter().position(|p| p.name == name))
        .filter_map(|index| u32::try_from(index).ok())
        .collect();
    indexes.sort_unstable();
    indexes.dedup();
    indexes.into()
}

/// Checks the signature of a top-level `main`: no type parameters, no
/// parameters, and `Nil` or `Result<Nil, E>` (§4.2.1, D-073, D-448). Any
/// module's `main` can be run (D-137), so every one is checked. Visibility
/// is free (D-163).
///
/// A `main` with type parameters is rejected too: `cheby run` has no way
/// to choose its type arguments or pass dictionaries for its bounds
/// (D-491).
fn main_ok(
    input: &TypesInput<'_>,
    sig: &LoweredFnSig,
    item: &ItemDef,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    let types = &input.globals.types;
    let ret_ok = sig.ret == Ty::NIL
        || contains_error(types, sig.ret)
        || matches!(
            types.kind(sig.ret),
            TyKind::Named { def, args }
                if *def == builtin::RESULT && args.first() == Some(&Ty::NIL)
        );
    let params_ok = sig.params.is_empty();
    let generics_ok = sig.generics.params.is_empty();
    if params_ok && ret_ok && generics_ok {
        return true;
    }
    let (span, label, help) = if !generics_ok {
        (
            sig.type_params_span.unwrap_or(item.name_span),
            "`main` takes no type parameters",
            "`cheby run` cannot choose type arguments; remove the type parameters, or give \
             the function another name if it is not an entry point",
        )
    } else if params_ok {
        (
            sig.ret_span.unwrap_or(item.name_span),
            "`main` must return `Nil` or `Result<Nil, E>`",
            "return `Nil`, or `Result<Nil, E>` to report an error; give the function another \
             name if it is not an entry point",
        )
    } else {
        (
            sig.param_list_span.unwrap_or(item.name_span),
            "`main` takes no parameters",
            "program arguments come from `env::args()`; give the function another name if it \
             is not an entry point",
        )
    };
    diags.push(
        Diagnostic::new(
            codes::INVALID_MAIN,
            "`main` must take no parameters and return `Nil` or `Result<Nil, E>`",
        )
        .with_primary(span, label)
        .with_note("any module's `main` can be run with `cheby run <module>` (D-137)")
        .with_help(help),
    );
    false
}
