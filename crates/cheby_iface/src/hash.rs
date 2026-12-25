//! Canonical interface encoding and its hash (B8, D-249).
//!
//! The encoding holds the non-`priv`, non-test, current items, sorted by
//! (namespace, name bytes). Definitions are referenced by module path,
//! namespace and name, types as a pre-order tree. There are no spans,
//! `FileId`s, `ModuleId`s, `DefIndex`es or interning numbers: a
//! `DefIndex` counts private and test items, so encoding it would change
//! dependents' inputs when a private helper or a `test` block is added
//! (D-249, D-265).

use std::fmt;

use cheby_package::{ModulePath, Target, Targets};
use std::hash::Hasher as _;

use siphasher::sip128::{Hasher128, SipHasher13};

use crate::{
    BuiltinType, ContractSig, CtorFields, DefId, DefIndex, DefKind, DepView, FnSig, ForeignTarget,
    Generics, Globals, Ice, IfaceItem, ItemSig, ModuleInterface, ModuleTable, Namespace, Reach,
    Refine, Ty, TyKind, TypeDef, TypeDefKind, Vis,
};

/// The format tag and version, first in every encoding. Version 1 can be
/// decoded as it is ([`crate::decode`], D-953): every list and string is
/// length-prefixed and every optional field and enum is tagged.
pub(crate) const MAGIC: &[u8] = b"CHBI\x01";

/// SipHash-1-3 128 of an interface encoding, with zero keys.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InterfaceHash(pub [u8; 16]);

impl fmt::Debug for InterfaceHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InterfaceHash(")?;
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        write!(f, ")")
    }
}

/// The hash of `iface`'s encoding. See [`encode`].
///
/// # Errors
///
/// An [`Ice`] if the interface refers to something `deps` cannot name.
pub fn interface_hash(
    iface: &ModuleInterface,
    deps: &DepView<'_>,
    modules: &ModuleTable,
    globals: &Globals,
) -> Result<InterfaceHash, Ice> {
    let bytes = encode(iface, deps, modules, globals)?;
    Ok(hash_encoding(&bytes))
}

/// The interface hash of an encoding's bytes: SipHash-1-3 128 with zero
/// keys (D-460). An artifact's reader checks its section H with it
/// (D-953).
#[must_use]
pub fn hash_encoding(bytes: &[u8]) -> InterfaceHash {
    let mut hasher = SipHasher13::new_with_keys(0, 0);
    hasher.write(bytes);
    InterfaceHash(hasher.finish128().as_bytes())
}

/// The items of `iface` that its encoding holds, as the decoder numbers
/// them (D-953): each non-`priv`, non-test, current top-level item in
/// encoded order (namespace, then name bytes), each followed by its
/// constructors or interface functions in declaration order.
///
/// An artifact's span section lists spans in this order, and the debug
/// round trip (D-954) pairs the original items with the decoded ones by it.
///
/// # Errors
///
/// An [`Ice`] if a type's constructor or an interface's function is
/// missing.
pub fn encoded_order(iface: &ModuleInterface, globals: &Globals) -> Result<Vec<DefIndex>, Ice> {
    let mut out = Vec::new();
    for index in encoded_top_level(iface, globals) {
        out.push(index);
        let item = iface.items.try_get(index, "item")?;
        let children: &[DefIndex] = match &item.sig {
            ItemSig::Type(TypeDef {
                kind: TypeDefKind::Adt { ctors },
                ..
            }) => ctors,
            ItemSig::Interface(i) => &i.fns,
            ItemSig::Fn(_)
            | ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => &[],
        };
        for &child in children {
            iface.items.try_get(child, "child item")?;
            out.push(child);
        }
    }
    Ok(out)
}

/// The top-level items `encode` writes, in its order.
fn encoded_top_level(iface: &ModuleInterface, globals: &Globals) -> Vec<DefIndex> {
    let mut keyed: Vec<(Namespace, &str, DefIndex)> = iface
        .items
        .iter_enumerated()
        .filter(|(index, item)| {
            item.parent.is_none()
                && item.vis != Vis::Priv
                && item.kind != DefKind::Test
                && iface.is_current(*index)
        })
        .filter_map(|(index, item)| {
            let ns = item.kind.encoded_namespace()?;
            Some((ns, globals.names.get(item.name), index))
        })
        .collect();
    keyed.sort_by(|a, b| (a.0, a.1.as_bytes()).cmp(&(b.0, b.1.as_bytes())));
    keyed.into_iter().map(|(_, _, index)| index).collect()
}

/// The canonical, versioned encoding of `iface`, which refers to other
/// modules' definitions through `deps`.
///
/// # Errors
///
/// An [`Ice`] if the interface refers to something `deps` cannot name.
pub fn encode(
    iface: &ModuleInterface,
    deps: &DepView<'_>,
    modules: &ModuleTable,
    globals: &Globals,
) -> Result<Vec<u8>, Ice> {
    let enc = Encoder {
        iface,
        deps,
        modules,
        globals,
    };
    let keyed = encoded_top_level(iface, globals);
    let mut out = Out::default();
    out.bytes.extend_from_slice(MAGIC);
    out.path(&modules.try_get(iface.module)?.path);
    out.len(keyed.len())?;
    for index in keyed {
        let item = iface.items.try_get(index, "item")?;
        enc.item(&mut out, item)?;
    }
    Ok(out.bytes)
}

#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
}

impl Out {
    fn byte(&mut self, b: u8) {
        self.bytes.push(b);
    }

    fn u32(&mut self, n: u32) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }

    fn len(&mut self, n: usize) -> Result<(), Ice> {
        let n = u32::try_from(n).map_err(|_| Ice::new("interface too large to encode"))?;
        self.u32(n);
        Ok(())
    }

    fn str(&mut self, s: &str) -> Result<(), Ice> {
        self.len(s.len())?;
        self.bytes.extend_from_slice(s.as_bytes());
        Ok(())
    }

    fn path(&mut self, path: &ModulePath) {
        // Module paths have few, short segments; a failure here is
        // impossible for paths that came from file names.
        let segments = path.segments();
        self.u32(u32::try_from(segments.len()).unwrap_or(u32::MAX));
        for segment in segments {
            let _ = self.str(segment);
        }
    }
}

struct Encoder<'a> {
    iface: &'a ModuleInterface,
    deps: &'a DepView<'a>,
    modules: &'a ModuleTable,
    globals: &'a Globals,
}

impl Encoder<'_> {
    fn name(&self, out: &mut Out, name: crate::Name) -> Result<(), Ice> {
        out.str(self.globals.names.get(name))
    }

    fn lookup(&self, def: DefId) -> Result<(&ModuleInterface, &IfaceItem), Ice> {
        let iface = if def.module == self.iface.module {
            Some(self.iface)
        } else {
            self.deps.get(def.module)
        }
        .ok_or_else(|| Ice::new(format!("interface refers to unreadable {def:?}")))?;
        let item = iface
            .item(def.index)
            .ok_or_else(|| Ice::new(format!("interface refers to missing {def:?}")))?;
        Ok((iface, item))
    }

    /// A reference to a definition: module path, a tag, and names.
    fn def_ref(&self, out: &mut Out, def: DefId) -> Result<(), Ice> {
        let (iface, item) = self.lookup(def)?;
        out.path(&self.modules.try_get(def.module)?.path);
        match (item.kind, item.kind.encoded_namespace(), item.parent) {
            (DefKind::Ctor | DefKind::InterfaceFn, _, Some(parent)) => {
                let parent = iface.items.try_get(parent, "parent item")?;
                out.byte(if item.kind == DefKind::Ctor { 2 } else { 3 });
                self.name(out, parent.name)?;
            }
            (_, Some(Namespace::Type), _) => out.byte(0),
            (_, Some(Namespace::Value), _) => out.byte(1),
            (_, None, _) => return Err(Ice::new("reference to an item in no namespace")),
        }
        self.name(out, item.name)
    }

    /// A shape of refined aliases (D-2718), tagged 0 for none.
    fn opt_refine(&self, out: &mut Out, shape: Option<&Refine>) -> Result<(), Ice> {
        if let Some(shape) = shape {
            out.byte(1);
            self.refine(out, shape)
        } else {
            out.byte(0);
            Ok(())
        }
    }

    /// A shape of refined aliases, pre-order (D-2718).
    fn refine(&self, out: &mut Out, shape: &Refine) -> Result<(), Ice> {
        match shape {
            Refine::Param(p) => {
                out.byte(0);
                out.u32(p.as_u32());
            }
            Refine::Check { alias, inner } => {
                out.byte(1);
                self.def_ref(out, *alias)?;
                self.opt_refine(out, inner.as_deref())?;
            }
            Refine::List(inner) => {
                out.byte(2);
                self.refine(out, inner)?;
            }
            Refine::Set(inner) => {
                out.byte(3);
                self.refine(out, inner)?;
            }
            Refine::Map { key, value } => {
                out.byte(4);
                self.opt_refine(out, key.as_deref())?;
                self.opt_refine(out, value.as_deref())?;
            }
            Refine::Tuple(elems) => {
                out.byte(5);
                out.len(elems.len())?;
                for elem in elems {
                    self.opt_refine(out, elem.as_ref())?;
                }
            }
            Refine::Named { def, args } => {
                out.byte(6);
                self.def_ref(out, *def)?;
                out.len(args.len())?;
                for arg in args {
                    self.opt_refine(out, arg.as_ref())?;
                }
            }
            Refine::Fn(params) => {
                out.byte(7);
                out.len(params.len())?;
                for param in params {
                    self.opt_refine(out, param.as_ref())?;
                }
            }
        }
        Ok(())
    }

    fn ty(&self, out: &mut Out, ty: Ty) -> Result<(), Ice> {
        match self.globals.types.kind(ty) {
            TyKind::Error => out.byte(0),
            TyKind::Never => out.byte(1),
            TyKind::Named { def, args } => {
                out.byte(2);
                self.def_ref(out, *def)?;
                self.tys(out, args)?;
            }
            TyKind::Tuple(elems) => {
                out.byte(3);
                self.tys(out, elems)?;
            }
            TyKind::Fn { params, ret } => {
                out.byte(4);
                self.tys(out, params)?;
                self.ty(out, *ret)?;
            }
            TyKind::Param(param) => {
                out.byte(5);
                out.u32(param.as_u32());
            }
            TyKind::Dyn { iface, args } => {
                out.byte(6);
                self.def_ref(out, *iface)?;
                self.tys(out, args)?;
            }
        }
        Ok(())
    }

    fn tys(&self, out: &mut Out, tys: &[Ty]) -> Result<(), Ice> {
        out.len(tys.len())?;
        tys.iter().try_for_each(|&ty| self.ty(out, ty))
    }

    fn generics(&self, out: &mut Out, generics: &Generics) -> Result<(), Ice> {
        out.len(generics.params.len())?;
        for param in &generics.params {
            self.name(out, param.name)?;
            out.len(param.bounds.len())?;
            for &bound in &param.bounds {
                self.def_ref(out, bound)?;
            }
        }
        Ok(())
    }

    fn item(&self, out: &mut Out, item: &IfaceItem) -> Result<(), Ice> {
        out.byte(kind_tag(item.kind));
        out.byte(vis_tag(item.vis));
        self.name(out, item.name)?;
        out.byte(targets_tag(item.targets));
        match &item.deprecated {
            Some(message) => {
                out.byte(1);
                out.str(message)?;
            }
            None => out.byte(0),
        }
        self.sig(out, &item.sig)
    }

    /// A function's contract (D-2340, D-2622): the clauses' texts, then the
    /// name of the check of its `requires` clauses, then that of an
    /// interface function's `ensures` clauses (D-2861).
    fn contract(&self, out: &mut Out, contract: Option<&ContractSig>) -> Result<(), Ice> {
        let Some(contract) = contract else {
            out.byte(0);
            return Ok(());
        };
        out.byte(1);
        for clauses in [&contract.requires, &contract.ensures] {
            out.len(clauses.len())?;
            for text in &**clauses {
                out.str(text)?;
            }
        }
        match &contract.decreases {
            Some(text) => {
                out.byte(1);
                out.str(text)?;
            }
            None => out.byte(0),
        }
        for check in [contract.check, contract.ensures_check] {
            match check {
                Some(check) => {
                    out.byte(1);
                    self.name(out, check)?;
                }
                None => out.byte(0),
            }
        }
        out.len(contract.wraps.len())?;
        for &(param, name) in &contract.wraps {
            out.u32(param);
            self.name(out, name)?;
        }
        match contract.result_wrap {
            Some(name) => {
                out.byte(1);
                self.name(out, name)?;
            }
            None => out.byte(0),
        }
        Ok(())
    }

    fn type_def(&self, out: &mut Out, t: &TypeDef) -> Result<(), Ice> {
        self.generics(out, &t.generics)?;
        out.byte(u8::from(t.exposed));
        match &t.home {
            Some(home) => {
                out.byte(1);
                out.path(home);
            }
            None => out.byte(0),
        }
        match &t.hooks {
            Some(hooks) => {
                out.byte(1);
                self.name(out, hooks.equal)?;
                self.name(out, hooks.hash)?;
                self.name(out, hooks.debug)?;
            }
            None => out.byte(0),
        }
        match &t.invariant {
            Some(invariant) => {
                out.byte(1);
                out.str(&invariant.text)?;
                self.name(out, invariant.check)?;
            }
            None => out.byte(0),
        }
        // The check of every construction (D-2719).
        match t.check {
            Some(check) => {
                out.byte(1);
                self.name(out, check)?;
            }
            None => out.byte(0),
        }
        match &t.kind {
            TypeDefKind::Builtin(b) => {
                out.byte(0);
                out.byte(builtin_tag(*b));
            }
            TypeDefKind::Adt { ctors } => {
                out.byte(1);
                out.len(ctors.len())?;
                for &ctor in ctors {
                    let item = self.iface.items.try_get(ctor, "constructor")?;
                    self.name(out, item.name)?;
                    self.sig(out, &item.sig)?;
                }
            }
            TypeDefKind::External => out.byte(2),
        }
        Ok(())
    }

    /// A function's signature in [`Self::sig`], from its tag 0.
    fn fn_sig(&self, out: &mut Out, f: &FnSig) -> Result<(), Ice> {
        out.byte(0);
        self.generics(out, &f.generics)?;
        out.len(f.params.len())?;
        for param in &f.params {
            self.name(out, param.name)?;
            self.ty(out, param.ty)?;
        }
        self.ty(out, f.ret)?;
        out.len(f.clamped.len())?;
        for &index in &f.clamped {
            out.u32(index);
        }
        for constructor in [f.initializer, f.call_site] {
            match constructor {
                Some(constructor) => {
                    out.byte(1);
                    self.name(out, constructor)?;
                }
                None => out.byte(0),
            }
        }
        out.byte(u8::from(f.call_site_counts));
        match &f.kernel {
            Some(symbol) => {
                out.byte(1);
                out.str(symbol)?;
            }
            None => out.byte(0),
        }
        match &f.js_kernel {
            Some(js) => {
                out.byte(1);
                out.str(&js.file)?;
                out.str(&js.name)?;
                out.byte(u8::from(js.is_async));
            }
            None => out.byte(0),
        }
        match f.capability {
            Some(capability) => {
                out.byte(1);
                out.str(capability.as_str())?;
            }
            None => out.byte(0),
        }
        self.contract(out, f.contract.as_deref())?;
        reach(out, f.reach.as_deref())
    }

    fn sig(&self, out: &mut Out, sig: &ItemSig) -> Result<(), Ice> {
        match sig {
            ItemSig::Fn(f) => self.fn_sig(out, f)?,
            ItemSig::Type(t) => {
                out.byte(1);
                self.type_def(out, t)?;
            }
            ItemSig::Ctor(c) => {
                out.byte(2);
                out.u32(c.tag);
                match &c.fields {
                    CtorFields::Unit => out.byte(0),
                    CtorFields::Positional(tys) => {
                        out.byte(1);
                        self.tys(out, tys)?;
                    }
                    CtorFields::Named(fields) => {
                        out.byte(2);
                        out.len(fields.len())?;
                        for &(name, ty) in fields {
                            self.name(out, name)?;
                            self.ty(out, ty)?;
                        }
                    }
                }
                // The fields that a construction wraps (D-2820).
                out.len(c.wraps.len())?;
                for (field, shape) in &c.wraps {
                    out.u32(*field);
                    self.refine(out, shape)?;
                }
            }
            ItemSig::Alias(a) => {
                out.byte(3);
                self.generics(out, &a.generics)?;
                self.ty(out, a.target)?;
                // A refined alias's condition and the refined aliases its
                // definition names (D-2528, D-2675).
                match &a.refinement {
                    Some(refinement) => {
                        out.byte(1);
                        out.str(&refinement.text)?;
                        self.name(out, refinement.check)?;
                    }
                    None => out.byte(0),
                }
                out.len(a.refined.len())?;
                for &refined in &a.refined {
                    self.def_ref(out, refined)?;
                }
                // Where they stand in the definition (D-2718).
                self.opt_refine(out, a.shape.as_ref())?;
            }
            ItemSig::Const(c) => {
                out.byte(4);
                self.ty(out, c.ty)?;
            }
            ItemSig::Interface(i) => {
                out.byte(5);
                out.len(i.embeds.len())?;
                for &embed in &i.embeds {
                    self.def_ref(out, embed)?;
                }
                out.len(i.fns.len())?;
                for &f in &i.fns {
                    let item = self.iface.items.try_get(f, "interface function")?;
                    self.name(out, item.name)?;
                    self.sig(out, &item.sig)?;
                }
            }
            ItemSig::InterfaceFn(f) => {
                out.byte(6);
                out.len(f.params.len())?;
                for param in &f.params {
                    self.name(out, param.name)?;
                    self.ty(out, param.ty)?;
                }
                self.ty(out, f.ret)?;
                // Its contract (D-2573, D-2861).
                self.contract(out, f.contract.as_deref())?;
            }
            ItemSig::Test => out.byte(7),
            // Tag 8 was `Unsupported` (E0038 at a declaration) until the
            // support gate left the front end (D-451); it is not reused.
            ItemSig::Error => out.byte(9),
        }
        Ok(())
    }
}

/// What a function can reach of foreign code (D-2780): its foreign
/// target and the function on the way, then the positions of its bounds,
/// its parameters and its checks' bounds.
fn reach(out: &mut Out, reach: Option<&Reach>) -> Result<(), Ice> {
    let Some(reach) = reach else {
        out.byte(0);
        return Ok(());
    };
    out.byte(1);
    match &reach.foreign {
        Some(foreign) => {
            out.byte(1);
            match &foreign.target {
                ForeignTarget::Function(path) => {
                    out.byte(0);
                    out.str(path)?;
                }
                ForeignTarget::Value => out.byte(1),
                ForeignTarget::Dyn => out.byte(2),
            }
            match &foreign.via {
                Some(via) => {
                    out.byte(1);
                    out.str(via)?;
                }
                None => out.byte(0),
            }
        }
        None => out.byte(0),
    }
    for list in [&reach.bounds, &reach.calls, &reach.checks] {
        out.len(list.len())?;
        for &index in &**list {
            out.u32(index);
        }
    }
    Ok(())
}

const fn kind_tag(kind: DefKind) -> u8 {
    match kind {
        DefKind::Fn => 0,
        DefKind::Type => 1,
        DefKind::Alias => 2,
        DefKind::Const => 3,
        DefKind::Interface => 4,
        DefKind::InterfaceFn => 5,
        DefKind::Ctor => 6,
        DefKind::Test => 7,
        DefKind::Check => 8,
    }
}

const fn vis_tag(vis: Vis) -> u8 {
    match vis {
        Vis::Priv => 0,
        Vis::Package => 1,
        Vis::Pub => 2,
    }
}

const fn targets_tag(targets: Targets) -> u8 {
    let native = if targets.contains(Target::Native) {
        1
    } else {
        0
    };
    let js = if targets.contains(Target::Js) { 2 } else { 0 };
    native | js
}

const fn builtin_tag(b: BuiltinType) -> u8 {
    match b {
        BuiltinType::Int => 0,
        BuiltinType::Float => 1,
        BuiltinType::String => 2,
        BuiltinType::List => 3,
        BuiltinType::Never => 4,
        BuiltinType::I8 => 5,
        BuiltinType::I16 => 6,
        BuiltinType::I32 => 7,
        BuiltinType::I64 => 8,
        BuiltinType::U8 => 9,
        BuiltinType::U16 => 10,
        BuiltinType::U32 => 11,
        BuiltinType::U64 => 12,
        BuiltinType::F32 => 13,
        BuiltinType::Map => 14,
        BuiltinType::Set => 15,
        BuiltinType::Bytes => 16,
    }
}

#[cfg(test)]
mod tests {
    use cheby_diag::{FileId, Span, TextRange, TextSize};

    use super::*;
    use crate::{
        IndexVec, InterfaceSet, ModuleId, ModuleInfo, PackageId, ParamSig, TypeHooks, builtin,
    };

    struct Setup {
        globals: Globals,
        modules: ModuleTable,
        set: InterfaceSet,
        module: ModuleId,
    }

    fn setup() -> Setup {
        let globals = Globals::new();
        let mut modules = ModuleTable::new();
        let module = modules
            .add(ModuleInfo {
                path: ModulePath::root("app"),
                package: PackageId::LOCAL,
                file: None,
            })
            .unwrap();
        let set = InterfaceSet::new(builtin::interface(&globals));
        Setup {
            globals,
            modules,
            set,
            module,
        }
    }

    fn span(start: u32) -> Span {
        Span::new(FileId::new(0), TextRange::empty(TextSize::from(start)))
    }

    fn func(s: &Setup, name: &str, vis: Vis, param: Ty, at: u32) -> IfaceItem {
        IfaceItem {
            name: s.globals.names.intern(name),
            kind: DefKind::Fn,
            vis,
            parent: None,
            span: Some(span(at)),
            targets: Targets::ALL,
            deprecated: None,
            sig: ItemSig::Fn(FnSig {
                generics: Generics::empty(),
                params: Box::new([ParamSig {
                    name: s.globals.names.intern("text"),
                    ty: param,
                }]),
                ret: Ty::NIL,
                clamped: Box::new([]),
                initializer: None,
                call_site: None,
                call_site_counts: false,
                kernel: None,
                js_kernel: None,
                capability: None,
                contract: None,
                reach: None,
            }),
        }
    }

    fn ty_item(s: &Setup, name: &str, hooks: Option<TypeHooks>) -> IfaceItem {
        IfaceItem {
            name: s.globals.names.intern(name),
            kind: DefKind::Type,
            vis: Vis::Pub,
            parent: None,
            span: None,
            targets: Targets::ALL,
            deprecated: None,
            sig: ItemSig::Type(TypeDef {
                generics: Generics::empty(),
                kind: TypeDefKind::External,
                exposed: false,
                home: None,
                hooks,
                invariant: None,
                check: None,
            }),
        }
    }

    fn hash_of(s: &Setup, items: Vec<IfaceItem>) -> InterfaceHash {
        let iface = ModuleInterface::new(
            s.module,
            PackageId::LOCAL,
            IndexVec::from_raw(items).unwrap(),
        )
        .unwrap();
        let allowed = [];
        let deps = DepView::new(&s.set, &allowed);
        interface_hash(&iface, &deps, &s.modules, &s.globals).unwrap()
    }

    /// A warm command adds a hit's private items after its hash was read
    /// (D-953, D-1256): nothing of them may reach an encoding.
    #[test]
    fn a_hidden_item_stays_out_of_the_encoding() {
        let s = setup();
        let items = vec![func(&s, "print", Vis::Pub, Ty::STRING, 0)];
        let mut iface = ModuleInterface::new(
            s.module,
            PackageId::LOCAL,
            IndexVec::from_raw(items).unwrap(),
        )
        .unwrap();
        let allowed = [];
        let deps = DepView::new(&s.set, &allowed);
        let before = encode(&iface, &deps, &s.modules, &s.globals).unwrap();
        let hidden = IfaceItem {
            sig: ItemSig::Error,
            ..func(&s, "helper", Vis::Priv, Ty::INT, 5)
        };
        let shown = IfaceItem {
            sig: ItemSig::Error,
            ..func(&s, "broken", Vis::Priv, Ty::INT, 9)
        };
        let hidden = iface.push_hidden(hidden).unwrap();
        let shown = iface.push(shown).unwrap();
        assert!(iface.is_hidden(hidden));
        assert!(!iface.is_hidden(shown));
        assert_eq!(
            encode(&iface, &deps, &s.modules, &s.globals).unwrap(),
            before
        );
    }

    #[test]
    fn hash_ignores_spans_private_items_and_order() {
        let s = setup();
        let list = s.globals.types.named(builtin::LIST, [Ty::INT]);
        let base = hash_of(
            &s,
            vec![
                func(&s, "print", Vis::Pub, Ty::STRING, 0),
                func(&s, "count", Vis::Package, list, 10),
            ],
        );
        // Spans and declaration order do not matter.
        let moved = hash_of(
            &s,
            vec![
                func(&s, "count", Vis::Package, list, 99),
                func(&s, "print", Vis::Pub, Ty::STRING, 50),
            ],
        );
        assert_eq!(base, moved);
        // A private helper and a test inserted before a pub item, which
        // shift every later DefIndex, do not matter either.
        let test = IfaceItem {
            name: s.globals.names.intern("a test"),
            kind: DefKind::Test,
            vis: Vis::Priv,
            parent: None,
            span: Some(span(0)),
            targets: Targets::ALL,
            deprecated: None,
            sig: ItemSig::Test,
        };
        let with_private = hash_of(
            &s,
            vec![
                func(&s, "helper", Vis::Priv, Ty::INT, 0),
                test,
                func(&s, "print", Vis::Pub, Ty::STRING, 0),
                func(&s, "count", Vis::Package, list, 10),
            ],
        );
        assert_eq!(base, with_private);
        // A signature change does matter.
        let changed = hash_of(
            &s,
            vec![
                func(&s, "print", Vis::Pub, Ty::INT, 0),
                func(&s, "count", Vis::Package, list, 10),
            ],
        );
        assert_ne!(base, changed);
        // So does visibility.
        let vis = hash_of(
            &s,
            vec![
                func(&s, "print", Vis::Package, Ty::STRING, 0),
                func(&s, "count", Vis::Package, list, 10),
            ],
        );
        assert_ne!(base, vis);
    }

    #[test]
    fn hash_covers_targets_deprecation_clamps_constructors_and_hooks() {
        let s = setup();
        let base_items = || vec![func(&s, "take", Vis::Pub, Ty::INT, 0)];
        let base = hash_of(&s, base_items());
        let with = |edit: &dyn Fn(&mut IfaceItem)| {
            let mut items = base_items();
            edit(&mut items[0]);
            hash_of(&s, items)
        };
        let native = with(&|item| item.targets = Targets::only(Target::Native));
        let js = with(&|item| item.targets = Targets::only(Target::Js));
        assert_ne!(base, native);
        assert_ne!(native, js);
        let deprecated = with(&|item| item.deprecated = Some("use `drop`".into()));
        let other_message = with(&|item| item.deprecated = Some("use `skip`".into()));
        assert_ne!(base, deprecated);
        assert_ne!(deprecated, other_message);
        let clamped = with(&|item| {
            if let ItemSig::Fn(f) = &mut item.sig {
                f.clamped = Box::new([0]);
            }
        });
        assert_ne!(base, clamped);
        let initializer = |constructor: &str| {
            with(&|item| {
                if let ItemSig::Fn(f) = &mut item.sig {
                    f.initializer = Some(s.globals.names.intern(constructor));
                }
            })
        };
        assert_ne!(base, initializer("take_at"));
        assert_ne!(initializer("take_at"), initializer("take_here"));
        let call_site = |constructor: &str| {
            with(&|item| {
                if let ItemSig::Fn(f) = &mut item.sig {
                    f.call_site = Some(s.globals.names.intern(constructor));
                }
            })
        };
        assert_ne!(base, call_site("take_at"));
        assert_ne!(call_site("take_at"), call_site("take_here"));
        // The two attributes name their constructors in different places.
        assert_ne!(initializer("take_at"), call_site("take_at"));
        // `counts` changes what a dependent may do with the function
        // (D-2519).
        let counted = with(&|item| {
            if let ItemSig::Fn(f) = &mut item.sig {
                f.call_site = Some(s.globals.names.intern("take_at"));
                f.call_site_counts = true;
            }
        });
        assert_ne!(call_site("take_at"), counted);
        let kernel = |symbol: &str| {
            with(&|item| {
                if let ItemSig::Fn(f) = &mut item.sig {
                    f.kernel = Some(symbol.into());
                }
            })
        };
        assert_ne!(base, kernel("cheby_list_length"));
        assert_ne!(kernel("cheby_list_length"), kernel("cheby_list_get"));
        let js = |name: &str, is_async: bool| {
            with(&|item| {
                if let ItemSig::Fn(f) = &mut item.sig {
                    f.js_kernel = Some(Box::new(crate::JsKernel {
                        file: "./list.mjs".into(),
                        name: name.into(),
                        is_async,
                    }));
                }
            })
        };
        assert_ne!(base, js("length", false));
        assert_ne!(js("length", false), js("get", false));
        assert_ne!(js("length", false), js("length", true));
        // The span is not part of the hash.
        assert_eq!(base, with(&|item| item.span = Some(span(77))));

        let names = &s.globals.names;
        let hooks = |equal: &str| TypeHooks {
            equal: names.intern(equal),
            hash: names.intern("hash_error"),
            debug: names.intern("debug_error"),
        };
        let plain = hash_of(&s, vec![ty_item(&s, "Error", None)]);
        let hooked = hash_of(&s, vec![ty_item(&s, "Error", Some(hooks("equal_error")))]);
        let other = hash_of(&s, vec![ty_item(&s, "Error", Some(hooks("same_error")))]);
        assert_ne!(plain, hooked);
        assert_ne!(hooked, other);
    }

    /// The same interface built in two fresh processes' tables, with names
    /// and types interned in a different order, encodes to the same bytes.
    #[test]
    fn encoding_is_byte_stable_across_runs() {
        let build = |warm_up: &[&str]| {
            let s = setup();
            for name in warm_up {
                s.globals.names.intern(name);
            }
            let tuple = s
                .globals
                .types
                .intern(TyKind::Tuple(Box::new([Ty::FLOAT, Ty::BOOL])));
            let list = s.globals.types.named(builtin::LIST, [tuple]);
            let items = vec![
                func(&s, "zeta", Vis::Pub, list, 3),
                func(&s, "alpha", Vis::Package, Ty::STRING, 9),
            ];
            let iface = ModuleInterface::new(
                s.module,
                PackageId::LOCAL,
                IndexVec::from_raw(items).unwrap(),
            )
            .unwrap();
            let allowed = [];
            let deps = DepView::new(&s.set, &allowed);
            encode(&iface, &deps, &s.modules, &s.globals).unwrap()
        };
        assert_eq!(build(&[]), build(&["alpha", "text", "x", "zeta"]));
    }

    #[test]
    fn encoding_is_stable() {
        let s = setup();
        let items = vec![func(&s, "print", Vis::Pub, Ty::STRING, 0)];
        let iface = ModuleInterface::new(
            s.module,
            PackageId::LOCAL,
            IndexVec::from_raw(items).unwrap(),
        )
        .unwrap();
        let allowed = [];
        let deps = DepView::new(&s.set, &allowed);
        let bytes = encode(&iface, &deps, &s.modules, &s.globals).unwrap();
        assert!(bytes.starts_with(MAGIC));
        assert_eq!(
            bytes,
            encode(&iface, &deps, &s.modules, &s.globals).unwrap()
        );
        // The builtin `String` is referenced by path and name.
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("<builtin>"));
        assert!(text.contains("String"));
        assert!(!text.contains("helper"));
    }

    #[test]
    fn builtin_interface_encodes() {
        let s = setup();
        let iface = builtin::interface(&s.globals);
        let allowed = [];
        let deps = DepView::new(&s.set, &allowed);
        let a = interface_hash(&iface, &deps, &s.modules, &s.globals).unwrap();
        let b = interface_hash(&iface, &deps, &s.modules, &s.globals).unwrap();
        assert_eq!(a, b);
    }
}
