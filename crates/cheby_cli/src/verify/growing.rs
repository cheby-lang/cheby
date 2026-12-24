//! Types that grow as they unfold: `type Nest<T> { Flat(T), Deep(Nest<(T, T)>) }`
//! holds a `Nest<(T, T)>`, which holds a `Nest<((T, T), (T, T))>`, without end.
//! A walk over the types inside a value ends only when it knows them (D-3094).

use cheby_iface::{DefId, ItemSig, Ty, TyKind, TypeDefKind};
use rustc_hash::{FxHashMap, FxHashSet};

use super::encode::field_tys;
use super::program::Program;
use super::sorts::subst;

/// A type parameter: the type and the parameter's place.
type Param = (DefId, usize);

/// For each type parameter, those of the types in the fields that name it, and
/// whether what the field gives them is larger than the parameter.
type Edges = FxHashMap<Param, Vec<(Param, bool)>>;

/// The types of the program that hold themselves, directly or through others,
/// with larger type arguments than their own.
pub(crate) fn growing(program: &Program<'_>) -> FxHashSet<DefId> {
    let mut edges = Edges::default();
    for (module, _) in program.input.modules().iter() {
        let Some(iface) = program.input.interfaces().get(module) else {
            continue;
        };
        for (index, item) in iface.items.iter_enumerated() {
            let def = DefId::new(module, index);
            if matches!(&item.sig, ItemSig::Type(t) if matches!(t.kind, TypeDefKind::Adt { .. })) {
                for ctor in program.ctors(def) {
                    for ty in field_tys(program, ctor) {
                        add(program, def, ty, &mut edges);
                    }
                }
            }
        }
    }
    // The order cannot show: the result is a set.
    edges
        .iter()
        .filter(|(from, to)| {
            to.iter()
                .any(|(to, larger)| *larger && leads(&edges, *to, **from))
        })
        .map(|(from, _)| from.0)
        .collect()
}

/// Adds the types that `ty`, in a field of the type `of`, gives arguments.
fn add(program: &Program<'_>, of: DefId, ty: Ty, edges: &mut Edges) {
    let inner: &[Ty] = match program.kind(ty) {
        TyKind::Named { def, args } => {
            for (at, &arg) in args.iter().enumerate() {
                let larger = !matches!(program.kind(arg), TyKind::Param(_));
                let mut named = Vec::new();
                params(program, arg, &mut named);
                for param in named {
                    let to = edges.entry((of, param)).or_default();
                    to.push(((*def, at), larger));
                }
            }
            args
        }
        TyKind::Tuple(tys) | TyKind::Dyn { args: tys, .. } => tys,
        TyKind::Fn { params, ret } => {
            add(program, of, *ret, edges);
            params
        }
        TyKind::Param(_) | TyKind::Never | TyKind::Error => return,
    };
    for &ty in inner {
        add(program, of, ty, edges);
    }
}

/// The places of the type parameters that `ty` names.
fn params(program: &Program<'_>, ty: Ty, out: &mut Vec<usize>) {
    match program.kind(ty) {
        TyKind::Param(param) => out.extend(usize::try_from(param.as_u32()).ok()),
        TyKind::Named { args: tys, .. } | TyKind::Tuple(tys) | TyKind::Dyn { args: tys, .. } => {
            tys.iter().for_each(|&ty| params(program, ty, out));
        }
        TyKind::Fn { params: tys, ret } => {
            tys.iter().for_each(|&ty| params(program, ty, out));
            params(program, *ret, out);
        }
        TyKind::Never | TyKind::Error => {}
    }
}

/// Whether what `from` stands for comes to `to`.
fn leads(edges: &Edges, from: Param, to: Param) -> bool {
    let mut seen = FxHashSet::default();
    let mut work = vec![from];
    while let Some(at) = work.pop() {
        if at == to {
            return true;
        }
        if seen.insert(at) {
            work.extend(edges.get(&at).into_iter().flatten().map(|(next, _)| *next));
        }
    }
    false
}

impl Program<'_> {
    /// The types that a walk over what a value of the type `def` with `args`
    /// holds goes on with. For a type that grows as it unfolds they are its
    /// arguments, and its fields' types with nothing for the parameters, so the
    /// walk meets each type inside it and ends.
    #[must_use]
    pub(crate) fn inside(&self, def: DefId, args: &[Ty]) -> Vec<Ty> {
        let fields = self
            .ctors(def)
            .into_iter()
            .flat_map(|ctor| field_tys(self, ctor));
        if !self.grows(def) {
            return fields.map(|ty| subst(self, ty, args)).collect();
        }
        let nothing = vec![Ty::NEVER; args.len()];
        let fields = fields.map(|ty| subst(self, ty, &nothing));
        args.iter().copied().chain(fields).collect()
    }
}
